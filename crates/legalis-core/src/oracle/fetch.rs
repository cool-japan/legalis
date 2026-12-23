//! Fetching oracle values from their sources (feature `oracle`).
//!
//! [`OracleFetcher`] answers an [`OracleRequest`] from the source the
//! request names, through legalis-net's clients:
//!
//! | source | how | request parameters |
//! |---|---|---|
//! | `HttpApi`, `GovernmentDb`, `InternalDb` | `GET <configured base URL><path>`, JSON | `path` (starts with `/`), `pointer` (RFC 6901), optional `timestamp_pointer` |
//! | `Chainlink` | `eth_call` of `decimals()` and `latestRoundData()` on an aggregator | `address` |
//! | `Api3` | `eth_call` of `read()` on a dAPI proxy | `address` |
//! | `BandProtocol` | `eth_call` of `getReferenceData(base, quote)` on a StdReference contract | `address`, `base`, `quote` |
//! | `Ipfs` | verified read of a file by CID through a gateway (feature `ipfs`), JSON | `cid`, `pointer`, optional `timestamp_pointer` |
//!
//! Each source must be configured ([`OracleFetcher::with_http_source`],
//! [`OracleFetcher::with_ethereum`], [`OracleFetcher::with_ipfs_gateway`])
//! or replaced by an application [`OracleClient`]
//! ([`OracleFetcher::with_client`]); an unconfigured source is
//! [`BackendError::NotConfigured`], never a local stand-in.
//!
//! # Freshness
//!
//! The time of a reading is the time the **source** reports (`updatedAt`,
//! the API3 timestamp, the older of Band's two update times, or the
//! `timestamp_pointer` value), never the time of the fetch. A reading is
//! rejected when that time lies more than [`OracleFetcher::with_max_future_skew`]
//! ahead of the injected clock, or (when a maximum age is set with
//! [`OracleFetcher::with_max_age`] or the request parameter `max_age`, in
//! seconds) further back than that maximum; a source without a time then
//! fails too. Chainlink rounds that are not complete (`updatedAt == 0` or
//! `answeredInRound < roundId`) are rejected.
//!
//! # Request paths
//!
//! The `path` of an HTTP request often comes from a statute or from another
//! system, while the base URL and the bearer token belong to the operator.
//! A request therefore never leaves the base URL: the path must start with
//! one `/`, and it is refused when it holds a scheme, a backslash, a
//! fragment, a control character, a dot segment in any spelling (`..`,
//! `%2e%2e`, `..;x`), an escape for `.`, `/`, `\`, `%` or a control
//! character before the `?`, or a malformed escape. The URL that the HTTP
//! client's parser builds from base and path is then compared with the base
//! again. A refused path is [`OracleFetchError::InvalidRequest`] and no
//! request is sent.
//!
//! # Trust
//!
//! A node or an HTTP endpoint is trusted for what it reports: an Ethereum
//! node that lies can return any contract state. Ask a node you operate, or
//! several. IPFS content is verified against its CID by legalis-net.

use super::abi::{self, AbiError};
use super::{OracleRequest, OracleSource, OracleValue};
use crate::backend::BackendError;
use crate::clock::{Clock, SystemClock};
use crate::money::Decimal;
use legalis_net::NetError;
use legalis_net::ethereum::{BlockTag, CallRequest, EthereumClient};
use legalis_net::http::{HttpClient, Request};
use legalis_net::redact::{REDACTED, redact_url};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// Default tolerance for a source time ahead of the local clock.
pub const DEFAULT_MAX_FUTURE_SKEW_SECONDS: u64 = 300;

/// Why a value could not be fetched.
#[derive(Debug, thiserror::Error)]
pub enum OracleFetchError {
    /// The source is not configured (or needs a cargo feature).
    #[error(transparent)]
    Backend(#[from] BackendError),
    /// A request parameter is missing or malformed.
    #[error("invalid oracle request: {0}")]
    InvalidRequest(String),
    /// The transport or the remote end failed.
    #[error(transparent)]
    Net(#[from] NetError),
    /// The answer is not what the source's format requires.
    #[error("invalid oracle response: {0}")]
    InvalidResponse(String),
    /// The reading is older than allowed.
    #[error("stale oracle value: {age_seconds} s old, at most {max_age_seconds} s allowed")]
    Stale {
        /// Age of the reading by the injected clock.
        age_seconds: u64,
        /// The maximum age.
        max_age_seconds: u64,
    },
    /// The reading claims a time ahead of the clock by more than the skew.
    #[error("oracle value from the future: {ahead_seconds} s ahead of the clock")]
    FromTheFuture {
        /// How far ahead.
        ahead_seconds: u64,
    },
    /// A maximum age is required but the source gave no time.
    #[error("oracle value has no time, but a maximum age is required")]
    MissingTimestamp,
    /// The on-chain round is not complete.
    #[error("incomplete oracle round: {0}")]
    IncompleteRound(String),
}

impl From<AbiError> for OracleFetchError {
    fn from(e: AbiError) -> Self {
        Self::InvalidResponse(e.to_string())
    }
}

/// A value read from a source.
#[derive(Debug, Clone, PartialEq)]
pub struct OracleReading {
    /// The source that answered.
    pub source: OracleSource,
    /// The value: `Integer` for whole numbers that fit `i64`, otherwise
    /// `Float` (the nearest `f64`; the exact value is in `decimal`), or
    /// the JSON string / boolean.
    pub value: OracleValue,
    /// The exact number for on-chain feeds and JSON numbers.
    pub decimal: Option<Decimal>,
    /// The time the source reports for the value (Unix seconds).
    pub observed_at: Option<i64>,
    /// The Chainlink round id.
    pub round_id: Option<u128>,
}

/// The future returned by [`OracleClient::fetch`].
pub type FetchFuture<'a> =
    Pin<Box<dyn Future<Output = Result<OracleReading, OracleFetchError>> + Send + 'a>>;

/// A source of oracle values. [`OracleFetcher`] implements it; an
/// application implements it for its own sources (e.g. a government
/// database) and registers it with [`OracleFetcher::with_client`].
pub trait OracleClient: Send + Sync {
    /// Answers `request`.
    fn fetch<'a>(&'a self, request: &'a OracleRequest) -> FetchFuture<'a>;
}

/// A configured JSON-over-HTTP source.
///
/// Every request of the source stays below its base URL: same scheme, host
/// and port, and a path below the base path. A request path is checked as
/// text before the URL is built (see the module documentation), and the URL
/// that the HTTP client's parser produces is checked against the base once
/// more before anything is sent.
#[derive(Clone)]
pub struct HttpJsonSource {
    http: HttpClient,
    base_url: String,
    /// The base URL as the HTTP client's parser writes it, ending in `/`:
    /// every request URL must start with it.
    base_prefix: String,
    bearer_token: Option<String>,
}

impl std::fmt::Debug for HttpJsonSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpJsonSource")
            .field("base_url", &redact_url(&self.base_url))
            .field(
                "bearer_token",
                &self.bearer_token.as_ref().map(|_| REDACTED),
            )
            .finish_non_exhaustive()
    }
}

impl HttpJsonSource {
    /// A source at `base_url` (scheme, host and optional path prefix, no
    /// trailing slash needed).
    ///
    /// # Errors
    ///
    /// [`OracleFetchError::InvalidRequest`] when `base_url` is not
    /// `http://` or `https://`, has no host or does not parse, or carries a
    /// query or a fragment (a request path appended to it would land inside
    /// them instead of selecting a resource below the base).
    pub fn new(http: HttpClient, base_url: &str) -> Result<Self, OracleFetchError> {
        if !(base_url.starts_with("https://") || base_url.starts_with("http://")) {
            return Err(OracleFetchError::InvalidRequest(
                "base URL must be http:// or https://".to_string(),
            ));
        }
        if base_url.contains(['?', '#']) {
            return Err(OracleFetchError::InvalidRequest(
                "base URL must not carry a query or a fragment".to_string(),
            ));
        }
        let base_url = base_url.trim_end_matches('/');
        let parsed = Request::get(base_url)
            .map_err(|e| OracleFetchError::InvalidRequest(format!("base URL: {e}")))?;
        let mut base_prefix = parsed.url().trim_end_matches('/').to_string();
        base_prefix.push('/');
        Ok(Self {
            http,
            base_url: base_url.to_string(),
            base_prefix,
            bearer_token: None,
        })
    }

    /// A `GET` request for `path` below the base URL.
    ///
    /// `path` is checked as text ([`checked_path`]); then the URL the HTTP
    /// client will really use is compared with the base, so that a spelling
    /// the text check does not know cannot move the request to another
    /// origin or above the base path.
    fn request_for(&self, path: &str) -> Result<Request, OracleFetchError> {
        let path = checked_path(path)?;
        self.confined(Request::get(&format!("{}{path}", self.base_url))?)
    }

    /// `request` when its URL, as the HTTP client's parser wrote it, lies
    /// below the base URL (same scheme, credentials, host and port, and a
    /// path below the base path).
    pub(super) fn confined(&self, request: Request) -> Result<Request, OracleFetchError> {
        if !request.url().starts_with(&self.base_prefix) {
            return Err(OracleFetchError::InvalidRequest(
                "the request leaves the configured base URL".to_string(),
            ));
        }
        Ok(request)
    }

    /// Sends `Authorization: Bearer <token>` with every request.
    #[must_use]
    pub fn with_bearer_token(mut self, token: impl Into<String>) -> Self {
        self.bearer_token = Some(token.into());
        self
    }
}

/// Answers [`OracleRequest`]s from configured sources (see the
/// [module documentation](self)).
#[derive(Clone)]
pub struct OracleFetcher {
    http_sources: HashMap<OracleSource, HttpJsonSource>,
    clients: HashMap<OracleSource, Arc<dyn OracleClient>>,
    ethereum: Option<EthereumClient>,
    #[cfg(feature = "ipfs")]
    ipfs: Option<legalis_net::ipfs::GatewayClient>,
    clock: Arc<dyn Clock>,
    max_age_seconds: Option<u64>,
    max_future_skew_seconds: u64,
}

impl std::fmt::Debug for OracleFetcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OracleFetcher")
            .field(
                "http_sources",
                &self.http_sources.keys().collect::<Vec<_>>(),
            )
            .field("clients", &self.clients.keys().collect::<Vec<_>>())
            .field("ethereum", &self.ethereum.is_some())
            .field("max_age_seconds", &self.max_age_seconds)
            .finish_non_exhaustive()
    }
}

impl Default for OracleFetcher {
    fn default() -> Self {
        Self::new()
    }
}

fn param<'a>(request: &'a OracleRequest, name: &str) -> Result<&'a str, OracleFetchError> {
    request
        .params
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| OracleFetchError::InvalidRequest(format!("missing parameter {name:?}")))
}

/// A relative path without scheme, authority, dot segments or controls.
///
/// Dot segments are refused in every spelling that a URL parser or a server
/// resolves like `.` or `..`: written out, percent-encoded (the WHATWG URL
/// parser behind the HTTP client treats `%2e` as a dot) and followed by path
/// parameters (`..;x`, which some servers strip before resolving). In the
/// part before `?`, an escape that stands for `.`, `/`, `\`, `%` or a control
/// character is refused, and so is a `%` that two hexadecimal digits do not
/// follow; the first three hide a segment boundary or a dot segment, `%25`
/// hides another escape from a server that decodes twice.
fn checked_path(path: &str) -> Result<&str, OracleFetchError> {
    let path_part = path.split_once('?').map_or(path, |(before, _)| before);
    let bad = !path.starts_with('/')
        || path.starts_with("//")
        || path.contains("://")
        || path
            .chars()
            .any(|c| c.is_control() || c == '\\' || c == '#')
        || path
            .split(['/', '?'])
            .any(|segment| segment == ".." || segment == ".")
        || path_part
            .split('/')
            .any(|segment| matches!(segment.split(';').next(), Some("." | "..")))
        || has_refused_escape(path_part);
    if bad {
        return Err(OracleFetchError::InvalidRequest(format!(
            "path {path:?} must be an absolute path below the configured base URL"
        )));
    }
    Ok(path)
}

/// Whether `path_part` holds a malformed percent escape, or one that stands
/// for `.`, `/`, `\`, `%` or a control character (see [`checked_path`]).
fn has_refused_escape(path_part: &str) -> bool {
    let mut bytes = path_part.bytes();
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            continue;
        }
        let digit = |b: Option<u8>| b.and_then(|b| char::from(b).to_digit(16));
        let (Some(high), Some(low)) = (digit(bytes.next()), digit(bytes.next())) else {
            return true;
        };
        let decoded = high * 16 + low;
        if decoded < 0x20 || matches!(decoded, 0x25 | 0x2e | 0x2f | 0x5c | 0x7f) {
            return true;
        }
    }
    false
}

/// `value` as a reading value: whole numbers that fit `i64` as `Integer`,
/// other numbers as `Float` with the exact decimal kept.
fn number_value(decimal: Decimal) -> OracleValue {
    let normalized = decimal.normalized();
    if normalized.scale() == 0
        && let Ok(i) = i64::try_from(normalized.units())
    {
        return OracleValue::Integer(i);
    }
    OracleValue::Float(decimal.to_f64_lossy())
}

/// A JSON value at a pointer as a reading value.
fn json_value(
    doc: &serde_json::Value,
    pointer: &str,
) -> Result<(OracleValue, Option<Decimal>), OracleFetchError> {
    let v = doc.pointer(pointer).ok_or_else(|| {
        OracleFetchError::InvalidResponse(format!("no value at JSON pointer {pointer:?}"))
    })?;
    match v {
        serde_json::Value::Bool(b) => Ok((OracleValue::Bool(*b), None)),
        serde_json::Value::String(s) => Ok((OracleValue::String(s.clone()), None)),
        serde_json::Value::Number(n) => match n.to_string().parse::<Decimal>() {
            Ok(d) => Ok((number_value(d), Some(d))),
            // Exponent notation or more digits than a Decimal holds: the
            // nearest f64, without claiming an exact value.
            Err(_) => match n.as_f64() {
                Some(f) if f.is_finite() => Ok((OracleValue::Float(f), None)),
                _ => Err(OracleFetchError::InvalidResponse(format!(
                    "number {n} at {pointer:?} is not representable"
                ))),
            },
        },
        other => Err(OracleFetchError::InvalidResponse(format!(
            "value at {pointer:?} is not a scalar: {}",
            match other {
                serde_json::Value::Null => "null",
                serde_json::Value::Array(_) => "array",
                _ => "object",
            }
        ))),
    }
}

/// A time at a pointer: Unix seconds (integer) or an RFC 3339 string.
fn json_time(doc: &serde_json::Value, pointer: &str) -> Result<i64, OracleFetchError> {
    match doc.pointer(pointer) {
        Some(serde_json::Value::Number(n)) => n.as_i64().ok_or_else(|| {
            OracleFetchError::InvalidResponse(format!("time at {pointer:?} is not whole seconds"))
        }),
        Some(serde_json::Value::String(s)) => chrono::DateTime::parse_from_rfc3339(s)
            .map(|t| t.timestamp())
            .map_err(|e| OracleFetchError::InvalidResponse(format!("time at {pointer:?}: {e}"))),
        _ => Err(OracleFetchError::InvalidResponse(format!(
            "no time at JSON pointer {pointer:?}"
        ))),
    }
}

fn address(
    request: &OracleRequest,
) -> Result<legalis_crypto::secp256k1::EthereumAddress, OracleFetchError> {
    param(request, "address")?
        .parse()
        .map_err(|e| OracleFetchError::InvalidRequest(format!("address: {e}")))
}

impl OracleFetcher {
    /// A fetcher with no source configured, the system clock, no maximum
    /// age and the default future skew.
    pub fn new() -> Self {
        Self {
            http_sources: HashMap::new(),
            clients: HashMap::new(),
            ethereum: None,
            #[cfg(feature = "ipfs")]
            ipfs: None,
            clock: Arc::new(SystemClock),
            max_age_seconds: None,
            max_future_skew_seconds: DEFAULT_MAX_FUTURE_SKEW_SECONDS,
        }
    }

    /// Serves `source` (normally `HttpApi`, `GovernmentDb` or `InternalDb`)
    /// from a JSON HTTP endpoint.
    #[must_use]
    pub fn with_http_source(mut self, source: OracleSource, http: HttpJsonSource) -> Self {
        self.http_sources.insert(source, http);
        self
    }

    /// Serves `source` with an application client (takes precedence over
    /// every built-in path).
    #[must_use]
    pub fn with_client(mut self, source: OracleSource, client: Arc<dyn OracleClient>) -> Self {
        self.clients.insert(source, client);
        self
    }

    /// The Ethereum JSON-RPC node for Chainlink, API3 and Band.
    #[must_use]
    pub fn with_ethereum(mut self, client: EthereumClient) -> Self {
        self.ethereum = Some(client);
        self
    }

    /// The IPFS gateway for `Ipfs` requests (feature `ipfs`).
    #[cfg(feature = "ipfs")]
    #[must_use]
    pub fn with_ipfs_gateway(mut self, gateway: legalis_net::ipfs::GatewayClient) -> Self {
        self.ipfs = Some(gateway);
        self
    }

    /// The clock that ages readings.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Rejects readings older than `seconds` (and readings without a time).
    #[must_use]
    pub fn with_max_age(mut self, seconds: u64) -> Self {
        self.max_age_seconds = Some(seconds);
        self
    }

    /// Tolerance for source times ahead of the clock.
    #[must_use]
    pub fn with_max_future_skew(mut self, seconds: u64) -> Self {
        self.max_future_skew_seconds = seconds;
        self
    }

    fn max_age(&self, request: &OracleRequest) -> Result<Option<u64>, OracleFetchError> {
        match request.params.get("max_age") {
            Some(s) => s.parse::<u64>().map(Some).map_err(|_| {
                OracleFetchError::InvalidRequest("max_age must be whole seconds".to_string())
            }),
            None => Ok(self.max_age_seconds),
        }
    }

    /// Applies the freshness rules of the module documentation.
    fn check_time(
        &self,
        observed_at: Option<i64>,
        max_age: Option<u64>,
    ) -> Result<(), OracleFetchError> {
        let now = self.clock.unix_seconds();
        if let Some(t) = observed_at {
            if t > now {
                let ahead = t.abs_diff(now);
                if ahead > self.max_future_skew_seconds {
                    return Err(OracleFetchError::FromTheFuture {
                        ahead_seconds: ahead,
                    });
                }
            } else if let Some(max) = max_age {
                let age = now.abs_diff(t);
                if age > max {
                    return Err(OracleFetchError::Stale {
                        age_seconds: age,
                        max_age_seconds: max,
                    });
                }
            }
        } else if max_age.is_some() {
            return Err(OracleFetchError::MissingTimestamp);
        }
        Ok(())
    }

    fn eth(&self, source: OracleSource) -> Result<&EthereumClient, OracleFetchError> {
        self.ethereum.as_ref().ok_or_else(|| {
            OracleFetchError::Backend(BackendError::not_configured(format!(
                "Ethereum JSON-RPC endpoint for {source} oracle requests"
            )))
        })
    }

    async fn eth_call(
        &self,
        source: OracleSource,
        to: legalis_crypto::secp256k1::EthereumAddress,
        data: Vec<u8>,
    ) -> Result<Vec<u8>, OracleFetchError> {
        let call = CallRequest::new().to(to).data(data);
        Ok(self.eth(source)?.call(&call, BlockTag::Latest).await?)
    }

    async fn fetch_chainlink(
        &self,
        request: &OracleRequest,
    ) -> Result<OracleReading, OracleFetchError> {
        let to = address(request)?;
        let decimals = abi::decode_chainlink_decimals(
            &self
                .eth_call(OracleSource::Chainlink, to, abi::chainlink_decimals_call())
                .await?,
        )?;
        let round = abi::decode_chainlink_round(
            &self
                .eth_call(
                    OracleSource::Chainlink,
                    to,
                    abi::chainlink_latest_round_call(),
                )
                .await?,
            decimals,
        )?;
        if round.updated_at == 0 {
            return Err(OracleFetchError::IncompleteRound(
                "updatedAt is 0".to_string(),
            ));
        }
        if round.answered_in_round < round.round_id {
            return Err(OracleFetchError::IncompleteRound(format!(
                "answeredInRound {} < roundId {}",
                round.answered_in_round, round.round_id
            )));
        }
        Ok(OracleReading {
            source: OracleSource::Chainlink,
            value: number_value(round.answer),
            decimal: Some(round.answer),
            observed_at: Some(round.updated_at),
            round_id: Some(round.round_id),
        })
    }

    async fn fetch_api3(&self, request: &OracleRequest) -> Result<OracleReading, OracleFetchError> {
        let to = address(request)?;
        let (value, timestamp) = abi::decode_api3_read(
            &self
                .eth_call(OracleSource::Api3, to, abi::api3_read_call())
                .await?,
        )?;
        if timestamp == 0 {
            return Err(OracleFetchError::IncompleteRound(
                "the dAPI has never been updated (timestamp 0)".to_string(),
            ));
        }
        Ok(OracleReading {
            source: OracleSource::Api3,
            value: number_value(value),
            decimal: Some(value),
            observed_at: Some(timestamp),
            round_id: None,
        })
    }

    async fn fetch_band(&self, request: &OracleRequest) -> Result<OracleReading, OracleFetchError> {
        let to = address(request)?;
        let base = param(request, "base")?;
        let quote = param(request, "quote")?;
        let (rate, base_time, quote_time) = abi::decode_band_reference(
            &self
                .eth_call(
                    OracleSource::BandProtocol,
                    to,
                    abi::band_reference_call(base, quote),
                )
                .await?,
        )?;
        Ok(OracleReading {
            source: OracleSource::BandProtocol,
            value: number_value(rate),
            decimal: Some(rate),
            observed_at: Some(base_time.min(quote_time)),
            round_id: None,
        })
    }

    async fn fetch_http(
        &self,
        source: OracleSource,
        request: &OracleRequest,
    ) -> Result<OracleReading, OracleFetchError> {
        let http = self.http_sources.get(&source).ok_or_else(|| {
            OracleFetchError::Backend(BackendError::not_configured(format!(
                "HTTP endpoint for {source} oracle requests"
            )))
        })?;
        let pointer = param(request, "pointer")?;
        let mut req = http
            .request_for(param(request, "path")?)?
            .header("accept", "application/json")?;
        if let Some(token) = &http.bearer_token {
            req = req.bearer_auth(token)?;
        }
        let doc: serde_json::Value = http.http.send(req).await?.json()?;
        Self::reading_from_json(source, &doc, request, pointer)
    }

    fn reading_from_json(
        source: OracleSource,
        doc: &serde_json::Value,
        request: &OracleRequest,
        pointer: &str,
    ) -> Result<OracleReading, OracleFetchError> {
        let (value, decimal) = json_value(doc, pointer)?;
        let observed_at = match request.params.get("timestamp_pointer") {
            Some(p) => Some(json_time(doc, p)?),
            None => None,
        };
        Ok(OracleReading {
            source,
            value,
            decimal,
            observed_at,
            round_id: None,
        })
    }

    #[cfg(feature = "ipfs")]
    async fn fetch_ipfs(&self, request: &OracleRequest) -> Result<OracleReading, OracleFetchError> {
        let gateway = self.ipfs.as_ref().ok_or_else(|| {
            OracleFetchError::Backend(BackendError::not_configured(
                "IPFS gateway for IPFS oracle requests",
            ))
        })?;
        let cid = legalis_crypto::multiformats::Cid::parse(param(request, "cid")?)
            .map_err(|e| OracleFetchError::InvalidRequest(format!("cid: {e}")))?;
        let pointer = param(request, "pointer")?;
        let bytes = gateway.cat_bytes(&cid).await?;
        let doc: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|e| OracleFetchError::InvalidResponse(format!("IPFS content: {e}")))?;
        Self::reading_from_json(OracleSource::Ipfs, &doc, request, pointer)
    }

    #[cfg(not(feature = "ipfs"))]
    async fn fetch_ipfs(
        &self,
        _request: &OracleRequest,
    ) -> Result<OracleReading, OracleFetchError> {
        Err(OracleFetchError::Backend(BackendError::unsupported(
            "IPFS oracle requests need the `ipfs` cargo feature of legalis-core",
        )))
    }

    /// Answers `request` from its source and checks freshness (see the
    /// [module documentation](self)).
    ///
    /// # Errors
    ///
    /// [`OracleFetchError`]; an unconfigured source is
    /// [`OracleFetchError::Backend`] with
    /// [`BackendError::NotConfigured`].
    pub async fn fetch(&self, request: &OracleRequest) -> Result<OracleReading, OracleFetchError> {
        let max_age = self.max_age(request)?;
        let reading = if let Some(client) = self.clients.get(&request.source) {
            client.fetch(request).await?
        } else {
            match request.source {
                OracleSource::Chainlink => self.fetch_chainlink(request).await?,
                OracleSource::Api3 => self.fetch_api3(request).await?,
                OracleSource::BandProtocol => self.fetch_band(request).await?,
                OracleSource::Ipfs => self.fetch_ipfs(request).await?,
                source @ (OracleSource::HttpApi
                | OracleSource::GovernmentDb
                | OracleSource::InternalDb) => self.fetch_http(source, request).await?,
            }
        };
        self.check_time(reading.observed_at, max_age)?;
        Ok(reading)
    }
}

impl OracleClient for OracleFetcher {
    fn fetch<'a>(&'a self, request: &'a OracleRequest) -> FetchFuture<'a> {
        Box::pin(OracleFetcher::fetch(self, request))
    }
}

impl super::OracleRegistry {
    /// Stores `reading` in the registered feed `id`: its value, and as the
    /// feed's `last_updated` the time the source reports.
    ///
    /// # Errors
    ///
    /// [`super::OracleError::FeedNotFound`]; [`super::OracleError::RequestFailed`]
    /// when the reading has no source time (or one before 1970), since the
    /// feed could only be dated with the time of the fetch.
    pub fn apply_reading(
        &mut self,
        id: &str,
        reading: &OracleReading,
    ) -> Result<(), super::OracleError> {
        let observed = reading
            .observed_at
            .and_then(|t| u64::try_from(t).ok())
            .ok_or_else(|| {
                super::OracleError::RequestFailed(
                    "the reading carries no source time to date the feed".to_string(),
                )
            })?;
        let feed = self
            .feeds
            .get_mut(id)
            .ok_or_else(|| super::OracleError::FeedNotFound(id.to_string()))?;
        feed.value = reading.value.clone();
        feed.last_updated = observed;
        Ok(())
    }
}

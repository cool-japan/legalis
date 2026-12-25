//! How submissions reach a regulator, and how its acknowledgement comes
//! back.
//!
//! Regulators run different, mostly proprietary filing systems (EDGAR
//! filings go through EDGARLink with SEC filer credentials; data protection
//! authorities and HHS run web portals), and this crate implements none of
//! them. [`SubmissionTransport`] is the seam: an implementation delivers a
//! [`RegulatorySubmission`] to a [`SubmissionEndpoint`] and reports the
//! receipt the receiving system issued. [`HttpSubmissionTransport`] (feature
//! `net`) speaks the small JSON protocol below to a gateway that the
//! operator runs or that a regulator offers, over HTTPS.
//!
//! # The gateway protocol (version 1)
//!
//! * Submit: `POST <endpoint url>` with `Content-Type: application/json`,
//!   `Idempotency-Key: <submission id>` and the body
//!   `{"protocol":"legalis-regulatory-submission/1","submission_id":..,
//!   "regulation":..,"format":"xbrl"|"xml"|"json"|"csv","metadata":{..},
//!   "content":".."}`.
//! * Status: `GET <endpoint url>/<receipt number>`.
//! * Both answer `2xx` with `{"receipt_number":"..","status":
//!   "pending"|"accepted"|"rejected","message":".."}` (`message`
//!   optional). The receipt number is 1-128 characters from
//!   `A-Z a-z 0-9 . _ -` and is never `.` or `..`; any other answer is an
//!   error, never a receipt.
//!
//! A non-2xx answer to the submission is a refusal (nothing was filed);
//! a broken connection or a timeout after the request was sent, and the
//! gateway errors 500, 502 and 504, leave the outcome unknown
//! ([`crate::AuditError::is_outcome_unknown`]): the submission keeps its
//! status, and sending it again carries the same idempotency key so that a
//! gateway can recognise the repeat.

use super::{RegulatorySubmission, SubmissionEndpoint};
use crate::{AuditError, AuditResult};
use serde::{Deserialize, Serialize};
use std::panic::{RefUnwindSafe, UnwindSafe};

/// The protocol name and version sent with every submission.
pub const GATEWAY_PROTOCOL: &str = "legalis-regulatory-submission/1";

/// The longest receipt number accepted from a gateway.
pub const MAX_RECEIPT_NUMBER_LEN: usize = 128;

/// The longest gateway message kept (longer ones are cut).
const MAX_MESSAGE_LEN: usize = 1024;

/// What the regulator (or its gateway) says about a submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum AcknowledgementStatus {
    /// Received, not yet accepted or rejected.
    Pending,
    /// Accepted by the regulator.
    Accepted,
    /// Rejected by the regulator.
    Rejected,
}

/// A receipt issued by the receiving system.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RegulatorReceipt {
    /// The receipt number issued by the receiving system.
    pub receipt_number: String,
    /// The state of the submission.
    pub status: AcknowledgementStatus,
    /// The receiving system's message, if any (at most 1024 characters).
    pub message: Option<String>,
}

impl RegulatorReceipt {
    /// A checked receipt: the receipt number must satisfy
    /// [`is_valid_receipt_number`].
    ///
    /// # Errors
    ///
    /// [`AuditError::ExportError`] for an invalid receipt number.
    pub fn new(
        receipt_number: impl Into<String>,
        status: AcknowledgementStatus,
        message: Option<String>,
    ) -> AuditResult<Self> {
        let receipt_number = receipt_number.into();
        if !is_valid_receipt_number(&receipt_number) {
            return Err(AuditError::ExportError(format!(
                "the receiving system returned an invalid receipt number {:?}",
                receipt_number.chars().take(64).collect::<String>()
            )));
        }
        let message = message.map(|m| m.chars().take(MAX_MESSAGE_LEN).collect());
        Ok(Self {
            receipt_number,
            status,
            message,
        })
    }
}

/// Whether `receipt` is 1-128 characters from `A-Z a-z 0-9 . _ -` and not
/// `.` or `..` (so that it is one safe URL path segment).
#[must_use]
pub fn is_valid_receipt_number(receipt: &str) -> bool {
    !receipt.is_empty()
        && receipt.len() <= MAX_RECEIPT_NUMBER_LEN
        && receipt != "."
        && receipt != ".."
        && receipt
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Delivers submissions and asks for their status.
///
/// Implementations report delivery only on the receiving system's
/// acknowledgement, pass "outcome unknown" on as
/// [`AuditError::outcome_unknown`], and report a missing endpoint or
/// credential as [`AuditError::not_configured`].
pub trait SubmissionTransport: Send + Sync + std::fmt::Debug + UnwindSafe + RefUnwindSafe {
    /// Delivers `submission` to `endpoint` and returns the receipt.
    ///
    /// # Errors
    ///
    /// Not configured, refused, outcome unknown, or an invalid answer.
    fn submit(
        &self,
        endpoint: &SubmissionEndpoint,
        submission: &RegulatorySubmission,
    ) -> AuditResult<RegulatorReceipt>;

    /// Asks `endpoint` for the state of the submission with
    /// `receipt_number`.
    ///
    /// # Errors
    ///
    /// Not configured, a failed request, or an invalid answer.
    fn status(
        &self,
        endpoint: &SubmissionEndpoint,
        receipt_number: &str,
    ) -> AuditResult<RegulatorReceipt>;
}

/// The JSON answer of the gateway protocol.
#[cfg(feature = "net")]
#[derive(Debug, Deserialize)]
struct GatewayAnswer {
    receipt_number: String,
    status: AcknowledgementStatus,
    #[serde(default)]
    message: Option<String>,
}

#[cfg(feature = "net")]
impl GatewayAnswer {
    fn into_receipt(self) -> AuditResult<RegulatorReceipt> {
        RegulatorReceipt::new(self.receipt_number, self.status, self.message)
    }
}

#[cfg(feature = "net")]
pub use http::{HttpSubmissionTransport, SubmissionCredentials};

#[cfg(feature = "net")]
mod http {
    use super::*;
    use crate::regulatory_automation::submission_api::SubmissionFormat;
    use legalis_net::http::{HttpClient, HttpClientOptions, Method, Request, RetryPolicy};
    use legalis_net::{NetError, TransportKind};
    use std::collections::{BTreeMap, HashMap};
    use std::sync::Mutex;
    use std::time::Duration;

    /// How [`HttpSubmissionTransport`] authenticates to one endpoint.
    #[derive(Clone)]
    #[non_exhaustive]
    pub enum SubmissionCredentials {
        /// `Authorization: Bearer <token>`.
        Bearer {
            /// The token.
            token: String,
        },
        /// HTTP basic authentication.
        Basic {
            /// The user name.
            username: String,
            /// The password.
            password: String,
        },
        /// A key in a named header.
        ApiKey {
            /// The header name.
            header: String,
            /// The key.
            key: String,
        },
    }

    impl std::fmt::Debug for SubmissionCredentials {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Bearer { .. } => f
                    .debug_struct("Bearer")
                    .field("token", &"<redacted>")
                    .finish(),
                Self::Basic { username, .. } => f
                    .debug_struct("Basic")
                    .field("username", username)
                    .field("password", &"<redacted>")
                    .finish(),
                Self::ApiKey { header, .. } => f
                    .debug_struct("ApiKey")
                    .field("header", header)
                    .field("key", &"<redacted>")
                    .finish(),
            }
        }
    }

    /// The gateway protocol of the module documentation over HTTPS, through
    /// legalis-net's [`HttpClient`] (certificate verification, hybrid
    /// post-quantum key exchange, no redirects, bounded answers). Requests
    /// are not retried automatically. Synchronous calls run the client on a
    /// thread of their own, so they also work inside an async runtime.
    pub struct HttpSubmissionTransport {
        // In a mutex only for the auto traits: the TLS client identity in
        // the options is not `RefUnwindSafe`, a mutex is (it is never held
        // across a call that can panic).
        options: Mutex<HttpClientOptions>,
        credentials: HashMap<String, SubmissionCredentials>,
        attempt_timeout: Duration,
        allow_plain_http: bool,
    }

    impl std::fmt::Debug for HttpSubmissionTransport {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let mut endpoints: Vec<&String> = self.credentials.keys().collect();
            endpoints.sort();
            f.debug_struct("HttpSubmissionTransport")
                .field("credentials_for", &endpoints)
                .field("attempt_timeout", &self.attempt_timeout)
                .field("allow_plain_http", &self.allow_plain_http)
                .finish_non_exhaustive()
        }
    }

    impl Clone for HttpSubmissionTransport {
        fn clone(&self) -> Self {
            Self {
                options: Mutex::new(self.options()),
                credentials: self.credentials.clone(),
                attempt_timeout: self.attempt_timeout,
                allow_plain_http: self.allow_plain_http,
            }
        }
    }

    impl Default for HttpSubmissionTransport {
        fn default() -> Self {
            Self::new(HttpClientOptions::new())
        }
    }

    impl HttpSubmissionTransport {
        /// A transport with the given client options (trust roots, proxy,
        /// TLS) and no credentials.
        #[must_use]
        pub fn new(options: HttpClientOptions) -> Self {
            Self {
                options: Mutex::new(options),
                credentials: HashMap::new(),
                attempt_timeout: Duration::from_secs(60),
                allow_plain_http: false,
            }
        }

        /// Credentials for the endpoint with id `endpoint_id`.
        #[must_use]
        pub fn with_credentials(
            mut self,
            endpoint_id: impl Into<String>,
            credentials: SubmissionCredentials,
        ) -> Self {
            self.credentials.insert(endpoint_id.into(), credentials);
            self
        }

        /// The time limit of one request (default 60 s).
        #[must_use]
        pub fn with_attempt_timeout(mut self, timeout: Duration) -> Self {
            self.attempt_timeout = timeout;
            self
        }

        /// Allows `http://` endpoint URLs. Credentials and filings then
        /// travel in clear text: only for a gateway on the same host.
        #[must_use]
        pub fn insecure_allow_plain_http(mut self) -> Self {
            self.allow_plain_http = true;
            self
        }

        fn base_url(&self, endpoint: &SubmissionEndpoint) -> AuditResult<String> {
            let url = endpoint.url.trim();
            if url.is_empty() {
                return Err(AuditError::not_configured(format!(
                    "submission URL of endpoint {}",
                    endpoint.id
                )));
            }
            let lower = url.to_ascii_lowercase();
            if !(lower.starts_with("https://")
                || (self.allow_plain_http && lower.starts_with("http://")))
            {
                return Err(AuditError::ExportError(format!(
                    "endpoint {} must use https (got {})",
                    endpoint.id,
                    legalis_net::redact::redact_url(url)
                )));
            }
            if url.contains(['?', '#']) {
                return Err(AuditError::ExportError(format!(
                    "endpoint {} URL must not carry a query or fragment",
                    endpoint.id
                )));
            }
            // The form the HTTP client's parser gives it (lower-case host,
            // default port dropped), without a trailing slash.
            let parsed = Request::new(Method::Get, url)?;
            Ok(parsed.url().trim_end_matches('/').to_string())
        }

        fn authenticate(
            &self,
            endpoint: &SubmissionEndpoint,
            mut request: Request,
        ) -> AuditResult<Request> {
            match self.credentials.get(&endpoint.id) {
                Some(SubmissionCredentials::Bearer { token }) => {
                    request = request.bearer_auth(token)?;
                }
                Some(SubmissionCredentials::Basic { username, password }) => {
                    let token = legalis_crypto::encoding::base64_encode(
                        format!("{username}:{password}").as_bytes(),
                    );
                    request = request.header("Authorization", &format!("Basic {token}"))?;
                }
                Some(SubmissionCredentials::ApiKey { header, key }) => {
                    request = request.header(header, key)?;
                }
                None if endpoint.authentication_required => {
                    return Err(AuditError::not_configured(format!(
                        "credentials for endpoint {}",
                        endpoint.id
                    )));
                }
                None => {}
            }
            Ok(request)
        }

        fn options(&self) -> HttpClientOptions {
            self.options
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }

        fn client(&self) -> AuditResult<HttpClient> {
            Ok(HttpClient::builder(self.options())
                .retry_policy(RetryPolicy::no_retries())
                .attempt_timeout(self.attempt_timeout)
                .build()
                .and_then(|c| c.without_redirects())?)
        }

        /// Sends `request` on a thread with its own runtime and parses the
        /// gateway answer.
        fn exchange(&self, request: Request, idempotent: bool) -> AuditResult<RegulatorReceipt> {
            let client = self.client()?;
            let response = std::thread::scope(|scope| {
                scope
                    .spawn(move || {
                        let runtime = tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                            .map_err(|e| {
                                AuditError::ExportError(format!(
                                    "cannot start the submission runtime: {e}"
                                ))
                            })?;
                        runtime
                            .block_on(client.send(request))
                            .map_err(|e| classify(e, idempotent))
                    })
                    .join()
                    .map_err(|_| {
                        AuditError::ExportError("the submission thread panicked".to_string())
                    })?
            })?;
            let answer: GatewayAnswer = response.json().map_err(|e| {
                AuditError::ExportError(format!("the gateway answer is not a receipt: {e}"))
            })?;
            answer.into_receipt()
        }
    }

    /// Classifies an HTTP failure. For a submission (`idempotent` false) a
    /// failure after the request may have been processed is "outcome
    /// unknown".
    fn classify(err: NetError, idempotent: bool) -> AuditError {
        let unknown = |err: NetError| {
            if idempotent {
                AuditError::from(err)
            } else {
                AuditError::outcome_unknown(format!("regulatory submission: {err}"))
            }
        };
        match err {
            NetError::Status {
                status: 500 | 502 | 504,
                ..
            } => unknown(err),
            NetError::Status {
                status,
                body_excerpt,
                ..
            } => AuditError::ExportError(format!(
                "the regulator endpoint refused the request (HTTP {status}): {}",
                body_excerpt.chars().take(256).collect::<String>()
            )),
            NetError::Transport {
                kind: TransportKind::Connect,
                ..
            } => AuditError::from(err),
            NetError::Transport { .. } | NetError::Timeout { .. } => unknown(err),
            NetError::RetryExhausted { last, .. } => classify(*last, idempotent),
            other => AuditError::from(other),
        }
    }

    fn format_name(format: SubmissionFormat) -> &'static str {
        match format {
            SubmissionFormat::Xbrl => "xbrl",
            SubmissionFormat::Xml => "xml",
            SubmissionFormat::Json => "json",
            SubmissionFormat::Csv => "csv",
        }
    }

    #[derive(Serialize)]
    struct Envelope<'a> {
        protocol: &'static str,
        submission_id: String,
        regulation: &'a str,
        format: &'static str,
        metadata: BTreeMap<&'a str, &'a str>,
        content: &'a str,
    }

    impl SubmissionTransport for HttpSubmissionTransport {
        fn submit(
            &self,
            endpoint: &SubmissionEndpoint,
            submission: &RegulatorySubmission,
        ) -> AuditResult<RegulatorReceipt> {
            let url = self.base_url(endpoint)?;
            let envelope = Envelope {
                protocol: GATEWAY_PROTOCOL,
                submission_id: submission.id.to_string(),
                regulation: &submission.regulation,
                format: format_name(submission.format),
                metadata: submission
                    .metadata
                    .iter()
                    .filter(|(k, _)| !k.starts_with(super::super::RESERVED_METADATA_PREFIX))
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect(),
                content: &submission.content,
            };
            let request = Request::new(Method::Post, &url)?
                .json(&envelope)?
                .header("accept", "application/json")?
                .idempotency_key(&submission.id.to_string())?;
            let request = self.authenticate(endpoint, request)?;
            self.exchange(request, false)
        }

        fn status(
            &self,
            endpoint: &SubmissionEndpoint,
            receipt_number: &str,
        ) -> AuditResult<RegulatorReceipt> {
            if !is_valid_receipt_number(receipt_number) {
                return Err(AuditError::InvalidRecord(format!(
                    "invalid receipt number {receipt_number:?}"
                )));
            }
            let base = self.base_url(endpoint)?;
            let request = Request::new(Method::Get, &format!("{base}/{receipt_number}"))?
                .header("accept", "application/json")?;
            // The receipt is one plain path segment; check that the parsed
            // URL still lies under the configured base.
            if !request.url().starts_with(&format!("{base}/")) {
                return Err(AuditError::InvalidRecord(format!(
                    "the status URL of receipt {receipt_number} leaves the endpoint"
                )));
            }
            let request = self.authenticate(endpoint, request)?;
            let receipt = self.exchange(request, true)?;
            if receipt.receipt_number != receipt_number {
                return Err(AuditError::ExportError(format!(
                    "the gateway answered for receipt {} instead of {receipt_number}",
                    receipt.receipt_number
                )));
            }
            Ok(receipt)
        }
    }
}

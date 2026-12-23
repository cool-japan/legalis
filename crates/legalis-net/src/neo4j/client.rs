//! The Neo4j HTTP client: auto-commit queries and explicit transactions
//! over the Query API v2 or the legacy transactional HTTP API.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use super::error::{Neo4jError, invalid_response};
use super::statement::{QueryResult, Statement};
use crate::error::NetError;
use crate::http::{Clock, HttpClient, HttpClientOptions, Method, Request, Response, RetryPolicy};
use crate::redact::REDACTED;

/// Default limit per HTTP attempt.
pub const DEFAULT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(30);
/// Default response-size limit.
pub const DEFAULT_MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;
/// The header Aura uses to pin a transaction to one cluster member.
pub const CLUSTER_AFFINITY_HEADER: &str = "neo4j-cluster-affinity";

/// Which HTTP API family the server speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Neo4jApi {
    /// The Query API v2 (Neo4j 5.19+ and Aura): `POST /db/{db}/query/v2`
    /// and `/db/{db}/query/v2/tx[/{id}[/commit]]`.
    #[default]
    Query,
    /// The legacy transactional HTTP API (Neo4j 4.x, and 5.x where it is
    /// still enabled; deprecated since 5.26): `POST /db/{db}/tx/commit`
    /// and `/db/{db}/tx[/{id}[/commit]]`.
    LegacyHttp,
}

/// Credentials. `Debug` output hides the password and token.
#[derive(Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Neo4jAuth {
    /// No `Authorization` header (servers with authentication disabled).
    #[default]
    None,
    /// HTTP Basic with a user name and password.
    Basic {
        /// The user name.
        user: String,
        /// The password.
        password: String,
    },
    /// A bearer token (SSO / OIDC-backed deployments).
    Bearer(String),
}

impl fmt::Debug for Neo4jAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("Neo4jAuth::None"),
            Self::Basic { user, .. } => f
                .debug_struct("Neo4jAuth::Basic")
                .field("user", user)
                .field("password", &REDACTED)
                .finish(),
            Self::Bearer(_) => write!(f, "Neo4jAuth::Bearer({REDACTED})"),
        }
    }
}

impl Neo4jAuth {
    /// HTTP Basic.
    pub fn basic(user: &str, password: &str) -> Self {
        Self::Basic {
            user: user.to_string(),
            password: password.to_string(),
        }
    }

    /// Bearer token.
    pub fn bearer(token: &str) -> Self {
        Self::Bearer(token.to_string())
    }

    fn header(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Basic { user, password } => Some(format!(
                "Basic {}",
                STANDARD.encode(format!("{user}:{password}"))
            )),
            Self::Bearer(token) => Some(format!("Bearer {token}")),
        }
    }
}

/// Builder for [`Neo4jClient`].
#[derive(Debug)]
pub struct Neo4jClientBuilder {
    base_url: String,
    database: String,
    api: Neo4jApi,
    auth: Neo4jAuth,
    options: HttpClientOptions,
    retry: RetryPolicy,
    clock: Option<Arc<dyn Clock>>,
    attempt_timeout: Duration,
    max_response_bytes: u64,
    follow_redirects: bool,
}

impl Neo4jClientBuilder {
    /// Follow HTTP redirects (off by default: a followed redirect would
    /// hand the credentials of every request to whatever origin the server
    /// names). With the opt-in, the redirect limit of the HTTP options
    /// applies.
    pub fn follow_redirects(mut self, follow: bool) -> Self {
        self.follow_redirects = follow;
        self
    }

    /// The database name (default `neo4j`).
    pub fn database(mut self, database: &str) -> Self {
        self.database = database.to_string();
        self
    }

    /// The API family (default [`Neo4jApi::Query`]).
    pub fn api(mut self, api: Neo4jApi) -> Self {
        self.api = api;
        self
    }

    /// Credentials.
    pub fn auth(mut self, auth: Neo4jAuth) -> Self {
        self.auth = auth;
        self
    }

    /// HTTP options (TLS trust, proxy, connect timeout).
    pub fn http_options(mut self, options: HttpClientOptions) -> Self {
        self.options = options;
        self
    }

    /// Retry policy for transport failures. Every Neo4j request is a
    /// non-idempotent `POST` (or a `DELETE` of a transaction), and commits
    /// are never retried whatever this policy says.
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// The clock for timeouts and pauses.
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Limit per HTTP attempt (default [`DEFAULT_ATTEMPT_TIMEOUT`]).
    pub fn attempt_timeout(mut self, timeout: Duration) -> Self {
        self.attempt_timeout = timeout;
        self
    }

    /// Response-size limit (default [`DEFAULT_MAX_RESPONSE_BYTES`]).
    pub fn max_response_bytes(mut self, limit: u64) -> Self {
        self.max_response_bytes = limit;
        self
    }

    /// Build the client.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for an empty base URL;
    /// [`NetError::InvalidUrl`] for a base URL that is not `http(s)`;
    /// [`NetError::InvalidRequest`] for an invalid database name; whatever
    /// [`HttpClientOptions::build`] reports.
    pub fn build(self) -> Result<Neo4jClient, NetError> {
        if self.base_url.is_empty() {
            return Err(NetError::not_configured("Neo4j base URL"));
        }
        let url = reqwest::Url::parse(&self.base_url).map_err(|e| NetError::InvalidUrl {
            url: crate::redact::redact_url(&self.base_url),
            reason: e.to_string(),
        })?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(NetError::InvalidUrl {
                url: crate::redact::redact_url(&self.base_url),
                reason: "the Neo4j HTTP API needs an http or https URL".to_string(),
            });
        }
        check_segment("database name", &self.database)?;
        let options = if self.follow_redirects {
            self.options
        } else {
            self.options.max_redirects(0)
        };
        let mut builder = HttpClient::builder(options)
            .retry_policy(self.retry)
            .attempt_timeout(self.attempt_timeout)
            .max_response_bytes(self.max_response_bytes);
        if let Some(clock) = self.clock {
            builder = builder.clock(clock);
        }
        Ok(Neo4jClient {
            http: builder.build()?,
            base: self.base_url.trim_end_matches('/').to_string(),
            database: self.database,
            api: self.api,
            auth: self.auth,
        })
    }
}

/// A Neo4j HTTP API client for one database.
///
/// See the [module documentation](super) for an example.
pub struct Neo4jClient {
    http: HttpClient,
    base: String,
    database: String,
    api: Neo4jApi,
    auth: Neo4jAuth,
}

impl fmt::Debug for Neo4jClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Neo4jClient")
            .field("base", &crate::redact::redact_url(&self.base))
            .field("database", &self.database)
            .field("api", &self.api)
            .field("auth", &self.auth)
            .finish_non_exhaustive()
    }
}

/// Path segments taken from configuration or from the server are limited
/// to a safe alphabet, so they can never change the request path.
fn check_segment(what: &str, value: &str) -> Result<(), NetError> {
    let ok = !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    if ok {
        Ok(())
    } else {
        Err(NetError::invalid_request(format!(
            "invalid Neo4j {what} {:?}",
            value.chars().take(64).collect::<String>()
        )))
    }
}

/// How a request is sent.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Send {
    /// May use the client's retry policy (transport failures only, as the
    /// requests are not idempotent).
    Normal,
    /// Never retried (commits, auto-commit queries).
    Once,
}

impl Neo4jClient {
    /// A builder for the server at `base_url` (`https://host:7473`,
    /// `http://host:7474`).
    pub fn builder(base_url: &str) -> Neo4jClientBuilder {
        Neo4jClientBuilder {
            base_url: base_url.to_string(),
            database: "neo4j".to_string(),
            api: Neo4jApi::Query,
            auth: Neo4jAuth::None,
            options: HttpClientOptions::new(),
            retry: RetryPolicy::new(),
            clock: None,
            attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            follow_redirects: false,
        }
    }

    /// The API family.
    pub fn api(&self) -> Neo4jApi {
        self.api
    }

    /// The database name.
    pub fn database(&self) -> &str {
        &self.database
    }

    /// Run `statement` in its own auto-commit transaction (never retried).
    ///
    /// # Errors
    ///
    /// [`NetError::Neo4j`] for errors reported by Neo4j (including
    /// authentication), [`NetError::Status`] for other HTTP failures,
    /// [`NetError::Timeout`] and transport errors.
    pub async fn run(&self, statement: &Statement) -> Result<QueryResult, NetError> {
        let (path, body) = match self.api {
            Neo4jApi::Query => (
                format!("/db/{}/query/v2", self.database),
                query_body(statement),
            ),
            Neo4jApi::LegacyHttp => (
                format!("/db/{}/tx/commit", self.database),
                legacy_body(Some(statement)),
            ),
        };
        let (value, _) = self
            .send(Method::Post, &path, Some(&body), None, Send::Once)
            .await?;
        parse_result(self.api, &value)
    }

    /// Open an explicit transaction.
    ///
    /// Dropping a [`Transaction`] without committing leaves it to expire
    /// on the server (60 s idle by default); call
    /// [`Transaction::rollback`] to end it at once.
    ///
    /// # Errors
    ///
    /// As [`Self::run`].
    pub async fn begin(&self) -> Result<Transaction<'_>, NetError> {
        let (path, body) = match self.api {
            Neo4jApi::Query => (format!("/db/{}/query/v2/tx", self.database), json!({})),
            Neo4jApi::LegacyHttp => (format!("/db/{}/tx", self.database), legacy_body(None)),
        };
        let (value, affinity) = self
            .send(Method::Post, &path, Some(&body), None, Send::Normal)
            .await?;
        let id = match self.api {
            Neo4jApi::Query => value
                .pointer("/transaction/id")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid_response("transaction.id missing"))?
                .to_string(),
            Neo4jApi::LegacyHttp => {
                let commit = value
                    .get("commit")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid_response("commit URL missing"))?;
                commit
                    .trim_end_matches('/')
                    .strip_suffix("/commit")
                    .and_then(|s| s.rsplit('/').next())
                    .ok_or_else(|| invalid_response("unexpected commit URL"))?
                    .to_string()
            }
        };
        check_segment("transaction id", &id).map_err(|_| invalid_response("bad transaction id"))?;
        Ok(Transaction {
            client: self,
            id,
            affinity,
            open: true,
        })
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        affinity: Option<&str>,
        mode: Send,
    ) -> Result<(Value, Option<String>), NetError> {
        let url = format!("{}{path}", self.base);
        let mut request = Request::new(method, &url)?
            .header("accept", "application/json")?
            .idempotent(false);
        if let Some(header) = self.auth.header() {
            request = request.header("authorization", &header)?;
        }
        if let Some(affinity) = affinity {
            request = request.header(CLUSTER_AFFINITY_HEADER, affinity)?;
        }
        if let Some(body) = body {
            request = request.json(body)?;
        }
        if mode == Send::Once {
            request = request.retry_policy(RetryPolicy::no_retries());
        }
        let response = self.http.send_any_status(request).await?;
        let affinity = response.header(CLUSTER_AFFINITY_HEADER).map(str::to_string);
        Ok((check_response(response)?, affinity))
    }
}

fn query_body(statement: &Statement) -> Value {
    json!({"statement": statement.text(), "parameters": statement.parameters()})
}

fn legacy_body(statement: Option<&Statement>) -> Value {
    let statements: Vec<Value> = statement
        .map(|s| json!({"statement": s.text(), "parameters": s.parameters()}))
        .into_iter()
        .collect();
    json!({ "statements": statements })
}

/// The first entry of an `errors` array, as a typed error.
fn first_error(value: &Value) -> Option<Neo4jError> {
    let error = value.get("errors")?.as_array()?.first()?;
    let code = error
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default();
    Some(Neo4jError::from_code(code, message))
}

fn check_response(response: Response) -> Result<Value, NetError> {
    let status = response.status();
    let parsed: Option<Value> = if response.body().is_empty() {
        Some(Value::Null)
    } else {
        serde_json::from_slice(response.body()).ok()
    };
    if let Some(error) = parsed.as_ref().and_then(first_error) {
        return Err(error.into());
    }
    if status == 401 || status == 403 {
        return Err(Neo4jError::Auth {
            code: String::new(),
            message: format!("HTTP {status}"),
        }
        .into());
    }
    if !response.is_success() {
        return Err(response
            .error_for_status()
            .err()
            .unwrap_or_else(|| invalid_response(format!("HTTP {status}"))));
    }
    parsed.ok_or_else(|| invalid_response("the body is not JSON"))
}

fn string_list(value: Option<&Value>, what: &str) -> Result<Vec<String>, NetError> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| invalid_response(format!("{what} has a non-string")))
            })
            .collect(),
        Some(_) => Err(invalid_response(format!("{what} is not an array"))),
    }
}

fn rows(value: Option<&Value>, what: &str) -> Result<Vec<Vec<Value>>, NetError> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|row| {
                row.as_array()
                    .cloned()
                    .ok_or_else(|| invalid_response(format!("a {what} entry is not an array")))
            })
            .collect(),
        Some(_) => Err(invalid_response(format!("{what} is not an array"))),
    }
}

fn parse_result(api: Neo4jApi, value: &Value) -> Result<QueryResult, NetError> {
    match api {
        Neo4jApi::Query => {
            let data = value
                .get("data")
                .ok_or_else(|| invalid_response("data missing"))?;
            QueryResult::new(
                string_list(data.get("fields"), "data.fields")?,
                rows(data.get("values"), "data.values")?,
                string_list(value.get("bookmarks"), "bookmarks")?,
            )
        }
        Neo4jApi::LegacyHttp => {
            let result = value
                .get("results")
                .and_then(Value::as_array)
                .and_then(|r| r.first())
                .ok_or_else(|| invalid_response("results missing"))?;
            let data = match result.get("data") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(entries)) => entries
                    .iter()
                    .map(|entry| entry.get("row").cloned().unwrap_or(Value::Null))
                    .collect(),
                Some(_) => return Err(invalid_response("data is not an array")),
            };
            QueryResult::new(
                string_list(result.get("columns"), "columns")?,
                rows(Some(&Value::Array(data)), "row")?,
                Vec::new(),
            )
        }
    }
}

/// An explicit transaction. Every method fails with
/// [`Neo4jError::TransactionClosed`] once the transaction was committed,
/// rolled back, or closed by a failed statement.
pub struct Transaction<'a> {
    client: &'a Neo4jClient,
    id: String,
    affinity: Option<String>,
    open: bool,
}

impl fmt::Debug for Transaction<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transaction")
            .field("id", &self.id)
            .field("open", &self.open)
            .finish_non_exhaustive()
    }
}

impl Transaction<'_> {
    /// The server's transaction id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Whether the transaction can still be used.
    pub fn is_open(&self) -> bool {
        self.open
    }

    fn path(&self, suffix: &str) -> String {
        let database = &self.client.database;
        match self.client.api {
            Neo4jApi::Query => format!("/db/{database}/query/v2/tx/{}{suffix}", self.id),
            Neo4jApi::LegacyHttp => format!("/db/{database}/tx/{}{suffix}", self.id),
        }
    }

    fn ensure_open(&self) -> Result<(), NetError> {
        if self.open {
            Ok(())
        } else {
            Err(Neo4jError::TransactionClosed.into())
        }
    }

    /// Run `statement` inside the transaction. A failure closes the
    /// transaction (the server rolls it back).
    ///
    /// # Errors
    ///
    /// As [`Neo4jClient::run`], and [`Neo4jError::TransactionClosed`].
    pub async fn run(&mut self, statement: &Statement) -> Result<QueryResult, NetError> {
        self.ensure_open()?;
        let body = match self.client.api {
            Neo4jApi::Query => query_body(statement),
            Neo4jApi::LegacyHttp => legacy_body(Some(statement)),
        };
        let outcome = self
            .client
            .send(
                Method::Post,
                &self.path(""),
                Some(&body),
                self.affinity.as_deref(),
                Send::Normal,
            )
            .await;
        match outcome {
            Ok((value, _)) => {
                if self.client.api == Neo4jApi::Query && value.get("transaction").is_none() {
                    self.open = false;
                }
                parse_result(self.client.api, &value)
            }
            Err(error) => {
                self.open = false;
                Err(error)
            }
        }
    }

    /// Commit, returning the bookmarks the server reports (Query API). The
    /// commit request is sent exactly once; on a timeout or transport
    /// error the outcome is unknown.
    ///
    /// # Errors
    ///
    /// As [`Neo4jClient::run`], and [`Neo4jError::TransactionClosed`].
    pub async fn commit(mut self) -> Result<Vec<String>, NetError> {
        self.ensure_open()?;
        self.open = false;
        let body = match self.client.api {
            Neo4jApi::Query => json!({}),
            Neo4jApi::LegacyHttp => legacy_body(None),
        };
        let (value, _) = self
            .client
            .send(
                Method::Post,
                &self.path("/commit"),
                Some(&body),
                self.affinity.as_deref(),
                Send::Once,
            )
            .await?;
        string_list(value.get("bookmarks"), "bookmarks")
    }

    /// Roll back.
    ///
    /// # Errors
    ///
    /// As [`Neo4jClient::run`], and [`Neo4jError::TransactionClosed`].
    pub async fn rollback(mut self) -> Result<(), NetError> {
        self.ensure_open()?;
        self.open = false;
        self.client
            .send(
                Method::Delete,
                &self.path(""),
                None,
                self.affinity.as_deref(),
                Send::Once,
            )
            .await
            .map(|_| ())
    }
}

#[cfg(test)]
mod mutation_tests {
    use super::*;
    use proptest::prelude::*;

    fn samples() -> Vec<Vec<u8>> {
        [
            &br#"{"data":{"fields":["n","m"],"values":[[1,"a"],[2.5,null]]},"bookmarks":["FB:kcwQ"]}"#[..],
            br#"{"results":[{"columns":["n"],"data":[{"row":[1],"meta":[null]},{"row":["\u00e9"]}]}],"errors":[]}"#,
            br#"{"results":[],"errors":[{"code":"Neo.ClientError.Security.Unauthorized","message":"no"}]}"#,
        ]
        .iter()
        .map(|s| s.to_vec())
        .collect()
    }

    fn parse(data: &[u8]) {
        let Ok(value) = serde_json::from_slice::<Value>(data) else {
            return;
        };
        let _ = first_error(&value);
        let _ = parse_result(Neo4jApi::Query, &value);
        let _ = parse_result(Neo4jApi::LegacyHttp, &value);
    }

    /// Every truncation, bit flip and number edit of valid answers of both
    /// APIs (and error documents) returns.
    #[test]
    fn every_mutation_of_valid_answers_returns() {
        for sample in samples() {
            for cut in crate::fuzz_support::every_truncation(&sample) {
                parse(cut);
            }
            for flipped in crate::fuzz_support::every_bit_flip(&sample) {
                parse(&flipped);
            }
            for edited in crate::fuzz_support::every_field_edit(&sample, true) {
                parse(&edited);
            }
        }
    }

    proptest! {

        #[test]
        fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..512)) {
            parse(&data);
        }
        #[test]
        fn structurally_mutated_answers_never_panic(
            data in crate::fuzz_support::one_mutated_text(samples()),
        ) {
            parse(&data);
        }
    }
}

//! Talking to an Elasticsearch cluster over legalis-net's HTTP client.

use super::{
    ElasticsearchConfig, ElasticsearchDocument, ElasticsearchExporter, ElasticsearchQuery,
    validate_index_name,
};
use crate::net_export;
use crate::{AuditError, AuditRecord, AuditResult};
use legalis_net::HttpClientOptions;
use legalis_net::http::{Request, RetryPolicy};
use serde::Deserialize;
use std::sync::Mutex;
use std::time::Duration;
use uuid::Uuid;

/// Default most documents in one bulk request.
pub const DEFAULT_MAX_BULK_DOCUMENTS: usize = 1000;

/// Default most bytes in one bulk request (Elasticsearch recommends bulk
/// requests of a few megabytes; its own limit is 100 MB).
pub const DEFAULT_MAX_BULK_BYTES: usize = 5 * 1024 * 1024;

/// Most hits a search may ask for (`from + size`; Elasticsearch's default
/// `index.max_result_window`).
pub const MAX_SEARCH_WINDOW: usize = 10_000;

/// How a client authenticates to the cluster.
#[derive(Clone)]
#[non_exhaustive]
pub enum ElasticsearchAuth {
    /// `Authorization: ApiKey <encoded>`, with the `encoded` value the
    /// create-API-key call returns.
    ApiKey(String),
    /// HTTP basic authentication.
    Basic {
        /// User name.
        username: String,
        /// Password.
        password: String,
    },
    /// `Authorization: Bearer <token>` (service account or OAuth token).
    Bearer(String),
}

impl std::fmt::Debug for ElasticsearchAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ApiKey(_) => f.write_str("ApiKey(REDACTED)"),
            Self::Basic { username, .. } => f
                .debug_struct("Basic")
                .field("username", username)
                .field("password", &"REDACTED")
                .finish(),
            Self::Bearer(_) => f.write_str("Bearer(REDACTED)"),
        }
    }
}

impl ElasticsearchAuth {
    fn header(&self) -> AuditResult<String> {
        let empty = |what: &str| Err(AuditError::not_configured(format!("Elasticsearch {what}")));
        match self {
            Self::ApiKey(key) if key.trim().is_empty() => empty("API key"),
            Self::ApiKey(key) => Ok(format!("ApiKey {}", key.trim())),
            Self::Basic { username, .. } if username.is_empty() => empty("user name"),
            Self::Basic { username, .. } if username.contains(':') => Err(AuditError::ExportError(
                "an Elasticsearch user name cannot contain ':'".into(),
            )),
            Self::Basic { username, password } => Ok(format!(
                "Basic {}",
                legalis_crypto::encoding::base64_encode(
                    format!("{username}:{password}").as_bytes()
                )
            )),
            Self::Bearer(token) if token.trim().is_empty() => empty("token"),
            Self::Bearer(token) => Ok(format!("Bearer {}", token.trim())),
        }
    }
}

/// One record that the cluster did not index.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BulkItemFailure {
    /// The record.
    pub record_id: Uuid,
    /// The index it was sent to.
    pub index: String,
    /// The item's HTTP status (`429` means "try again later").
    pub status: u16,
    /// Elasticsearch's error type (for example `mapper_parsing_exception`).
    pub error_type: String,
    /// Elasticsearch's reason, at most 512 characters.
    pub reason: String,
}

/// What a bulk request did, item by item.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct BulkReport {
    /// Records the cluster indexed, in the order given.
    pub indexed: Vec<Uuid>,
    /// Records the cluster refused.
    pub failed: Vec<BulkItemFailure>,
    /// Bulk requests sent.
    pub requests: usize,
}

impl BulkReport {
    /// Whether every record was indexed.
    pub fn is_complete(&self) -> bool {
        self.failed.is_empty()
    }
}

/// The result of a search.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SearchResults {
    /// Number of matching documents as the cluster reports it.
    pub total: u64,
    /// Whether `total` is a lower bound (`"relation": "gte"`).
    pub total_is_lower_bound: bool,
    /// The documents of this page.
    pub documents: Vec<ElasticsearchDocument>,
}

/// A client of one Elasticsearch cluster (see the module documentation).
pub struct ElasticsearchClient {
    endpoint: String,
    exporter: ElasticsearchExporter,
    auth: Option<ElasticsearchAuth>,
    allow_http: bool,
    /// In a mutex so that the client keeps the unwind safety of the other
    /// exporters (a TLS client identity is not unwind safe).
    http_options: Mutex<HttpClientOptions>,
    retry_policy: RetryPolicy,
    attempt_timeout: Duration,
    max_bulk_documents: usize,
    max_bulk_bytes: usize,
}

impl std::fmt::Debug for ElasticsearchClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ElasticsearchClient")
            .field("endpoint", &legalis_net::redact::redact_url(&self.endpoint))
            .field("config", self.exporter.config())
            .field("auth", &self.auth)
            .field("max_bulk_documents", &self.max_bulk_documents)
            .field("max_bulk_bytes", &self.max_bulk_bytes)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct BulkAnswer {
    #[serde(default)]
    items: Vec<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Deserialize)]
struct BulkItem {
    #[serde(rename = "_index", default)]
    index: String,
    #[serde(rename = "_id", default)]
    id: Option<String>,
    status: u16,
    #[serde(default)]
    error: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct SearchAnswer {
    hits: Hits,
}

#[derive(Deserialize)]
struct Hits {
    total: Option<Total>,
    #[serde(default)]
    hits: Vec<Hit>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Total {
    Object { value: u64, relation: String },
    Number(u64),
}

#[derive(Deserialize)]
struct Hit {
    #[serde(rename = "_source")]
    source: ElasticsearchDocument,
}

impl ElasticsearchClient {
    /// A client of the cluster at `endpoint` (an `https` base URL) that
    /// writes as `config` says.
    ///
    /// # Errors
    ///
    /// A not-configured error for an empty endpoint;
    /// [`AuditError::ExportError`] for an endpoint that is not an `https`
    /// base URL or an index name Elasticsearch would refuse.
    pub fn new(endpoint: &str, config: ElasticsearchConfig) -> AuditResult<Self> {
        Self::build(endpoint, config, false)
    }

    /// [`ElasticsearchClient::new`] that also accepts a plain `http`
    /// endpoint (a cluster on the same host). Credentials are sent in the
    /// clear then.
    ///
    /// # Errors
    ///
    /// As [`ElasticsearchClient::new`].
    pub fn new_allowing_plain_http(
        endpoint: &str,
        config: ElasticsearchConfig,
    ) -> AuditResult<Self> {
        Self::build(endpoint, config, true)
    }

    fn build(endpoint: &str, config: ElasticsearchConfig, allow_http: bool) -> AuditResult<Self> {
        let endpoint = net_export::endpoint(endpoint, allow_http, "Elasticsearch")?;
        validate_index_name(&config.index, false)?;
        if let Some(prefix) = &config.index_prefix {
            validate_index_name(prefix, false)?;
        }
        Ok(Self {
            endpoint,
            exporter: ElasticsearchExporter::new(config),
            auth: None,
            allow_http,
            http_options: Mutex::new(HttpClientOptions::new()),
            retry_policy: RetryPolicy::new(),
            attempt_timeout: net_export::DEFAULT_ATTEMPT_TIMEOUT,
            max_bulk_documents: DEFAULT_MAX_BULK_DOCUMENTS,
            max_bulk_bytes: DEFAULT_MAX_BULK_BYTES,
        })
    }

    /// Authenticates with `auth`.
    #[must_use]
    pub fn with_auth(mut self, auth: ElasticsearchAuth) -> Self {
        self.auth = Some(auth);
        self
    }

    /// Uses `options` for the HTTP client (trust roots, proxies, client
    /// identity).
    #[must_use]
    pub fn with_http_options(self, options: HttpClientOptions) -> Self {
        if let Ok(mut current) = self.http_options.lock() {
            *current = options;
        }
        self
    }

    /// The retry policy (legalis-net's default otherwise).
    #[must_use]
    pub fn with_retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry_policy = policy;
        self
    }

    /// The limit of one request attempt (default 30 s).
    #[must_use]
    pub fn with_attempt_timeout(mut self, timeout: Duration) -> Self {
        self.attempt_timeout = timeout;
        self
    }

    /// Most documents and bytes in one bulk request (at least one
    /// document each).
    #[must_use]
    pub fn with_bulk_limits(mut self, documents: usize, bytes: usize) -> Self {
        self.max_bulk_documents = documents.max(1);
        self.max_bulk_bytes = bytes.max(1);
        self
    }

    /// The exporter that renders the documents.
    pub fn exporter(&self) -> &ElasticsearchExporter {
        &self.exporter
    }

    /// Whether a plain `http` endpoint is accepted.
    pub fn allows_plain_http(&self) -> bool {
        self.allow_http
    }

    fn http(&self) -> AuditResult<legalis_net::http::HttpClient> {
        let options = self
            .http_options
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        net_export::client(options, self.retry_policy.clone(), self.attempt_timeout)
    }

    fn authorize(&self, request: Request) -> AuditResult<Request> {
        Ok(match &self.auth {
            Some(auth) => request.header("Authorization", &auth.header()?)?,
            None => request,
        })
    }

    /// [`ElasticsearchClient::bulk_index_async`], blocking the calling
    /// thread (also inside a Tokio runtime).
    ///
    /// # Errors
    ///
    /// As [`ElasticsearchClient::bulk_index_async`].
    pub fn bulk_index(&self, records: &[AuditRecord]) -> AuditResult<BulkReport> {
        net_export::block_on(|| self.bulk_index_async(records))
    }

    /// Indexes `records` through `/_bulk`, under their record ids.
    ///
    /// Items the cluster refused are listed in [`BulkReport::failed`];
    /// the call itself fails only when a whole request failed.
    ///
    /// # Errors
    ///
    /// [`AuditError::ExportError`] for a refused request, a document
    /// larger than the bulk limit (nothing is sent then), an answer that
    /// does not account for every document, or a failure after earlier
    /// batches were indexed (the message says how many); a not-configured
    /// error for empty credentials.
    pub async fn bulk_index_async(&self, records: &[AuditRecord]) -> AuditResult<BulkReport> {
        let mut entries = Vec::with_capacity(records.len());
        for record in records {
            let index = self.exporter.config.get_index_name(&record.timestamp);
            validate_index_name(&index, false)?;
            let document = ElasticsearchDocument::try_from_record(record)?;
            let action = serde_json::json!({ "index": { "_index": index, "_id": record.id } });
            let text = format!(
                "{}\n{}\n",
                serde_json::to_string(&action)?,
                serde_json::to_string(&document)?
            );
            if text.len() > self.max_bulk_bytes {
                return Err(AuditError::ExportError(format!(
                    "Elasticsearch: the document of record {} is {} bytes, more than the bulk \
                     limit ({}); nothing was sent",
                    record.id,
                    text.len(),
                    self.max_bulk_bytes
                )));
            }
            entries.push((record.id, index, text));
        }
        let mut report = BulkReport::default();
        if entries.is_empty() {
            return Ok(report);
        }
        let client = self.http()?;
        let url = format!("{}/_bulk", self.endpoint);
        let mut start = 0;
        while start < entries.len() {
            let mut end = start;
            let mut bytes = 0;
            while end < entries.len()
                && end - start < self.max_bulk_documents
                && (end == start || bytes + entries[end].2.len() <= self.max_bulk_bytes)
            {
                bytes += entries[end].2.len();
                end += 1;
            }
            let batch = &entries[start..end];
            let body: String = batch.iter().map(|(_, _, t)| t.as_str()).collect();
            let request = self
                .authorize(Request::post(&url)?)?
                .header("Accept", "application/json")?
                .body(body.into_bytes(), "application/x-ndjson")?
                .idempotent(true);
            let answer = match client.send(request).await {
                Ok(response) => response.json::<BulkAnswer>().map_err(|e| {
                    AuditError::ExportError(format!("Elasticsearch bulk answer: {e}"))
                }),
                Err(e) => Err(net_export::classify(e, true, "Elasticsearch bulk request")),
            }
            .map_err(|e| partial(e, &report))?;
            read_items(batch, answer, &mut report).map_err(|e| partial(e, &report))?;
            report.requests += 1;
            start = end;
        }
        Ok(report)
    }

    /// [`ElasticsearchClient::put_index_template_async`], blocking.
    ///
    /// # Errors
    ///
    /// As [`ElasticsearchClient::put_index_template_async`].
    pub fn put_index_template(&self, name: &str) -> AuditResult<()> {
        net_export::block_on(|| self.put_index_template_async(name))
    }

    /// Installs the composable index template
    /// ([`ElasticsearchExporter::create_composable_index_template`]) as
    /// `name`; an existing template of that name is replaced.
    ///
    /// # Errors
    ///
    /// [`AuditError::ExportError`] for a name Elasticsearch would refuse or
    /// a refused request.
    pub async fn put_index_template_async(&self, name: &str) -> AuditResult<()> {
        validate_index_name(name, false)?;
        let url = format!("{}/_index_template/{name}", self.endpoint);
        let request = self
            .authorize(Request::put(&url)?)?
            .json(&self.exporter.create_composable_index_template())?
            .idempotent(true);
        let response = self
            .http()?
            .send(request)
            .await
            .map_err(|e| net_export::classify(e, true, "Elasticsearch index template"))?;
        let answer: serde_json::Value = response
            .json()
            .map_err(|e| AuditError::ExportError(format!("Elasticsearch template answer: {e}")))?;
        if answer.get("acknowledged") == Some(&serde_json::Value::Bool(true)) {
            Ok(())
        } else {
            Err(AuditError::ExportError(
                "Elasticsearch did not acknowledge the index template".into(),
            ))
        }
    }

    /// [`ElasticsearchClient::search_async`], blocking.
    ///
    /// # Errors
    ///
    /// As [`ElasticsearchClient::search_async`].
    pub fn search(&self, query: &ElasticsearchQuery) -> AuditResult<SearchResults> {
        net_export::block_on(|| self.search_async(query))
    }

    /// Runs `query` over every index this client writes to
    /// ([`ElasticsearchConfig::index_pattern`]).
    ///
    /// # Errors
    ///
    /// [`AuditError::ExportError`] when `from + size` exceeds
    /// [`MAX_SEARCH_WINDOW`], for a refused request or an answer whose
    /// hits are not audit documents.
    pub async fn search_async(&self, query: &ElasticsearchQuery) -> AuditResult<SearchResults> {
        if query.offset().saturating_add(query.result_size()) > MAX_SEARCH_WINDOW {
            return Err(AuditError::ExportError(format!(
                "Elasticsearch: from + size may be at most {MAX_SEARCH_WINDOW}"
            )));
        }
        let pattern = self.exporter.config.index_pattern();
        validate_index_name(&pattern, true)?;
        let url = format!("{}/{pattern}/_search", self.endpoint);
        let request = self
            .authorize(Request::post(&url)?)?
            .json(&query.build())?
            .idempotent(true);
        let response = self
            .http()?
            .send(request)
            .await
            .map_err(|e| net_export::classify(e, true, "Elasticsearch search"))?;
        let answer: SearchAnswer = response
            .json()
            .map_err(|e| AuditError::ExportError(format!("Elasticsearch search answer: {e}")))?;
        let (total, total_is_lower_bound) = match answer.hits.total {
            Some(Total::Object { value, relation }) => (value, relation == "gte"),
            Some(Total::Number(value)) => (value, false),
            None => (answer.hits.hits.len() as u64, false),
        };
        Ok(SearchResults {
            total,
            total_is_lower_bound,
            documents: answer.hits.hits.into_iter().map(|h| h.source).collect(),
        })
    }
}

fn partial(err: AuditError, report: &BulkReport) -> AuditError {
    if report.requests == 0 {
        return err;
    }
    let note = format!(
        " ({} records were indexed and {} refused by {} earlier requests)",
        report.indexed.len(),
        report.failed.len(),
        report.requests
    );
    match err {
        AuditError::ExportError(m) => AuditError::ExportError(m + &note),
        other => other,
    }
}

/// Matches the answer's items to the batch, in order.
fn read_items(
    batch: &[(Uuid, String, String)],
    answer: BulkAnswer,
    report: &mut BulkReport,
) -> AuditResult<()> {
    if answer.items.len() != batch.len() {
        return Err(AuditError::ExportError(format!(
            "Elasticsearch answered {} bulk items for {} documents",
            answer.items.len(),
            batch.len()
        )));
    }
    for ((record_id, index, _), item) in batch.iter().zip(answer.items) {
        let value = item.get("index").cloned().ok_or_else(|| {
            AuditError::ExportError("Elasticsearch bulk item is not an index result".into())
        })?;
        let item: BulkItem = serde_json::from_value(value)
            .map_err(|e| AuditError::ExportError(format!("Elasticsearch bulk item: {e}")))?;
        if item
            .id
            .as_deref()
            .is_some_and(|id| id != record_id.to_string())
        {
            return Err(AuditError::ExportError(format!(
                "Elasticsearch bulk items are out of order (expected {record_id})"
            )));
        }
        if (200..300).contains(&item.status) && item.error.is_none() {
            report.indexed.push(*record_id);
        } else {
            let error = item.error.unwrap_or(serde_json::Value::Null);
            let text = |key: &str| {
                error
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .chars()
                    .take(512)
                    .collect::<String>()
            };
            report.failed.push(BulkItemFailure {
                record_id: *record_id,
                index: if item.index.is_empty() {
                    index.clone()
                } else {
                    item.index
                },
                status: item.status,
                error_type: text("type"),
                reason: text("reason"),
            });
        }
    }
    Ok(())
}

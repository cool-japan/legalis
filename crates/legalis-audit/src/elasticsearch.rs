//! Elasticsearch export for audit trails.
//!
//! [`ElasticsearchExporter`] renders audit records in the Bulk API format
//! (NDJSON), builds index templates and [`ElasticsearchQuery`] builds
//! searches. With the `net` feature (on by default),
//! [`ElasticsearchClient`] sends them to a cluster:
//!
//! * [`ElasticsearchClient::bulk_index`] posts records to `/_bulk` in
//!   batches ([`DEFAULT_MAX_BULK_DOCUMENTS`] documents and
//!   [`DEFAULT_MAX_BULK_BYTES`] bytes per request by default) and reads
//!   every item of the answer: Elasticsearch answers `200` even when some
//!   documents were refused, so a [`BulkReport`] lists which records were
//!   indexed and which failed, with their status and reason;
//! * [`ElasticsearchClient::put_index_template`] installs a composable
//!   index template (`PUT /_index_template/<name>`);
//! * [`ElasticsearchClient::search`] runs an [`ElasticsearchQuery`]
//!   (`POST /<indices>/_search`) and returns the documents.
//!
//! Every document is indexed under the record id (`_id`), so repeating a
//! bulk request stores the same documents again instead of copies, and
//! requests are retried by legalis-net's retry policy. Index and template
//! names are checked against Elasticsearch's naming rules before they are
//! put into a URL path.

use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Elasticsearch export configuration.
#[derive(Debug, Clone)]
pub struct ElasticsearchConfig {
    /// Index name
    pub index: String,
    /// Index prefix (e.g., "audit-log-")
    pub index_prefix: Option<String>,
    /// Use time-based indices (e.g., "audit-log-2024.01")
    pub time_based_indices: bool,
    /// Document type (deprecated in ES 7.x+, kept for compatibility)
    pub doc_type: Option<String>,
}

impl Default for ElasticsearchConfig {
    fn default() -> Self {
        Self {
            index: "audit-trail".to_string(),
            index_prefix: None,
            time_based_indices: false,
            doc_type: None,
        }
    }
}

impl ElasticsearchConfig {
    /// Creates a new configuration with the given index name.
    pub fn new(index: impl Into<String>) -> Self {
        Self {
            index: index.into(),
            ..Default::default()
        }
    }

    /// Sets the index prefix for time-based indices.
    pub fn with_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.index_prefix = Some(prefix.into());
        self
    }

    /// Enables time-based indices (e.g., "audit-log-2024.01").
    pub fn with_time_based_indices(mut self) -> Self {
        self.time_based_indices = true;
        self
    }

    /// The pattern that matches every index this configuration writes to
    /// (`<index>*`, or `<prefix>-*` with time-based indices).
    pub fn index_pattern(&self) -> String {
        if self.time_based_indices {
            let prefix = self.index_prefix.as_deref().unwrap_or(&self.index);
            format!("{prefix}-*")
        } else {
            format!("{}*", self.index)
        }
    }

    /// Gets the index name for a specific timestamp.
    pub(crate) fn get_index_name(&self, timestamp: &DateTime<Utc>) -> String {
        if self.time_based_indices {
            let prefix = self.index_prefix.as_deref().unwrap_or(&self.index);
            format!("{}-{}", prefix, timestamp.format("%Y.%m"))
        } else {
            self.index.clone()
        }
    }
}

/// Elasticsearch document for an audit record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElasticsearchDocument {
    /// Record ID
    pub id: String,
    /// Timestamp
    #[serde(rename = "@timestamp")]
    pub timestamp: DateTime<Utc>,
    /// Event type
    pub event_type: String,
    /// Actor information
    pub actor: serde_json::Value,
    /// Statute ID
    pub statute_id: String,
    /// Subject ID
    pub subject_id: String,
    /// Decision context
    pub context: serde_json::Value,
    /// Decision result
    pub result: serde_json::Value,
    /// Previous hash
    pub previous_hash: Option<String>,
    /// Record hash
    pub record_hash: String,
}

impl ElasticsearchDocument {
    /// The document of `record`.
    ///
    /// # Errors
    ///
    /// [`AuditError::SerializationError`] when a part of the record cannot
    /// be rendered as JSON (the `From` conversion puts `null` there
    /// instead).
    pub fn try_from_record(record: &AuditRecord) -> AuditResult<Self> {
        Ok(Self {
            id: record.id.to_string(),
            timestamp: record.timestamp,
            event_type: format!("{:?}", record.event_type),
            actor: serde_json::to_value(&record.actor)?,
            statute_id: record.statute_id.clone(),
            subject_id: record.subject_id.to_string(),
            context: serde_json::to_value(&record.context)?,
            result: serde_json::to_value(&record.result)?,
            previous_hash: record.previous_hash.clone(),
            record_hash: record.record_hash.clone(),
        })
    }
}

impl From<&AuditRecord> for ElasticsearchDocument {
    fn from(record: &AuditRecord) -> Self {
        Self {
            id: record.id.to_string(),
            timestamp: record.timestamp,
            event_type: format!("{:?}", record.event_type),
            actor: serde_json::to_value(&record.actor).unwrap_or_default(),
            statute_id: record.statute_id.clone(),
            subject_id: record.subject_id.to_string(),
            context: serde_json::to_value(&record.context).unwrap_or_default(),
            result: serde_json::to_value(&record.result).unwrap_or_default(),
            previous_hash: record.previous_hash.clone(),
            record_hash: record.record_hash.clone(),
        }
    }
}

/// Longest index or template name Elasticsearch accepts (bytes).
pub const MAX_INDEX_NAME_BYTES: usize = 255;

/// Checks `name` against Elasticsearch's index naming rules (lower case,
/// none of `\ / * ? " < > | , # :` or spaces, not starting with `-`, `_`
/// or `+`, not `.` or `..`, at most [`MAX_INDEX_NAME_BYTES`] bytes);
/// `allow_wildcard` also admits `*` (index patterns).
///
/// # Errors
///
/// [`AuditError::ExportError`] naming the rule that `name` breaks.
pub fn validate_index_name(name: &str, allow_wildcard: bool) -> AuditResult<()> {
    let refuse = |why: &str| {
        Err(AuditError::ExportError(format!(
            "Elasticsearch index name {:?} {why}",
            name.chars().take(64).collect::<String>()
        )))
    };
    if name.is_empty() {
        return refuse("is empty");
    }
    if name.len() > MAX_INDEX_NAME_BYTES {
        return refuse("is longer than 255 bytes");
    }
    if name == "." || name == ".." {
        return refuse("is . or ..");
    }
    if name.starts_with(['-', '_', '+']) {
        return refuse("starts with -, _ or +");
    }
    for c in name.chars() {
        let bad = c.is_uppercase()
            || c.is_whitespace()
            || c.is_control()
            || matches!(
                c,
                '\\' | '/' | '?' | '"' | '<' | '>' | '|' | ',' | '#' | ':' | '%'
            )
            || (c == '*' && !allow_wildcard);
        if bad {
            return refuse(&format!("contains {c:?}"));
        }
    }
    Ok(())
}

#[cfg(feature = "net")]
mod client;
#[cfg(feature = "net")]
pub use client::{
    BulkItemFailure, BulkReport, DEFAULT_MAX_BULK_BYTES, DEFAULT_MAX_BULK_DOCUMENTS,
    ElasticsearchAuth, ElasticsearchClient, MAX_SEARCH_WINDOW, SearchResults,
};

/// Elasticsearch bulk API exporter.
#[derive(Debug, Clone)]
pub struct ElasticsearchExporter {
    config: ElasticsearchConfig,
}

impl ElasticsearchExporter {
    /// Creates a new Elasticsearch exporter with the given configuration.
    pub fn new(config: ElasticsearchConfig) -> Self {
        Self { config }
    }

    /// Creates a new Elasticsearch exporter with default configuration.
    pub fn with_index(index: impl Into<String>) -> Self {
        Self::new(ElasticsearchConfig::new(index))
    }

    /// Exports a single audit record as a bulk API operation.
    pub fn export_record(&self, record: &AuditRecord) -> AuditResult<String> {
        let index_name = self.config.get_index_name(&record.timestamp);
        let doc = ElasticsearchDocument::from(record);

        let action = json!({
            "index": {
                "_index": index_name,
                "_id": record.id.to_string(),
            }
        });

        let document = serde_json::to_value(&doc)?;

        Ok(format!(
            "{}\n{}\n",
            serde_json::to_string(&action)?,
            serde_json::to_string(&document)?
        ))
    }

    /// Exports multiple audit records as bulk API operations.
    pub fn export_bulk(&self, records: &[AuditRecord]) -> AuditResult<String> {
        let mut bulk = String::new();
        for record in records {
            bulk.push_str(&self.export_record(record)?);
        }
        Ok(bulk)
    }

    /// Exports records as newline-delimited JSON (NDJSON).
    pub fn export_ndjson(&self, records: &[AuditRecord]) -> AuditResult<String> {
        let mut ndjson = String::new();
        for record in records {
            let doc = ElasticsearchDocument::from(record);
            ndjson.push_str(&serde_json::to_string(&doc)?);
            ndjson.push('\n');
        }
        Ok(ndjson)
    }

    /// Exports records as a JSON array (for debugging).
    pub fn export_json_array(&self, records: &[AuditRecord]) -> AuditResult<serde_json::Value> {
        let docs: Vec<ElasticsearchDocument> = records.iter().map(|r| r.into()).collect();
        Ok(serde_json::to_value(&docs)?)
    }

    /// The configuration.
    pub fn config(&self) -> &ElasticsearchConfig {
        &self.config
    }

    /// Creates a legacy (`/_template`) Elasticsearch index template for
    /// audit records. See
    /// [`ElasticsearchExporter::create_composable_index_template`] for the
    /// `/_index_template` form.
    pub fn create_index_template(&self) -> serde_json::Value {
        json!({
            "index_patterns": [self.config.index_pattern()],
            "settings": Self::template_settings(),
            "mappings": Self::template_mappings(),
        })
    }

    /// Creates a composable index template (the body of
    /// `PUT /_index_template/<name>`, Elasticsearch 7.8 and later).
    pub fn create_composable_index_template(&self) -> serde_json::Value {
        json!({
            "index_patterns": [self.config.index_pattern()],
            "priority": 100,
            "template": {
                "settings": Self::template_settings(),
                "mappings": Self::template_mappings(),
            },
            "_meta": { "description": "legalis-audit records" }
        })
    }

    fn template_settings() -> serde_json::Value {
        json!({
            "number_of_shards": 1,
            "number_of_replicas": 1,
            "index": {
                "refresh_interval": "5s"
            }
        })
    }

    fn template_mappings() -> serde_json::Value {
        json!({
                "properties": {
                    "@timestamp": { "type": "date" },
                    "id": { "type": "keyword" },
                    "event_type": { "type": "keyword" },
                    "statute_id": { "type": "keyword" },
                    "subject_id": { "type": "keyword" },
                    "record_hash": { "type": "keyword" },
                    "previous_hash": { "type": "keyword" },
                    "actor": { "type": "object" },
                    "context": { "type": "object" },
                    "result": { "type": "object" }
                }
        })
    }
}

/// Elasticsearch query builder for searching audit records.
#[derive(Debug, Clone, Default)]
pub struct ElasticsearchQuery {
    must: Vec<serde_json::Value>,
    filter: Vec<serde_json::Value>,
    range: Option<serde_json::Value>,
    size: usize,
    from: usize,
}

impl ElasticsearchQuery {
    /// Creates a new Elasticsearch query.
    pub fn new() -> Self {
        Self {
            must: Vec::new(),
            filter: Vec::new(),
            range: None,
            size: 100,
            from: 0,
        }
    }

    /// Adds a statute ID filter.
    pub fn statute_id(mut self, statute_id: impl Into<String>) -> Self {
        self.filter.push(json!({
            "term": {
                "statute_id": statute_id.into()
            }
        }));
        self
    }

    /// Adds a subject ID filter.
    pub fn subject_id(mut self, subject_id: impl Into<String>) -> Self {
        self.filter.push(json!({
            "term": {
                "subject_id": subject_id.into()
            }
        }));
        self
    }

    /// Adds an event type filter.
    pub fn event_type(mut self, event_type: impl Into<String>) -> Self {
        self.filter.push(json!({
            "term": {
                "event_type": event_type.into()
            }
        }));
        self
    }

    /// Adds a time range filter.
    pub fn time_range(mut self, start: DateTime<Utc>, end: DateTime<Utc>) -> Self {
        self.range = Some(json!({
            "range": {
                "@timestamp": {
                    "gte": start.to_rfc3339(),
                    "lte": end.to_rfc3339()
                }
            }
        }));
        self
    }

    /// Sets the result size (default: 100).
    pub fn size(mut self, size: usize) -> Self {
        self.size = size;
        self
    }

    /// Sets the offset for pagination.
    pub fn from(mut self, from: usize) -> Self {
        self.from = from;
        self
    }

    /// The result size.
    pub fn result_size(&self) -> usize {
        self.size
    }

    /// The pagination offset.
    pub fn offset(&self) -> usize {
        self.from
    }

    /// Builds the Elasticsearch query JSON.
    pub fn build(&self) -> serde_json::Value {
        let mut bool_query = json!({});

        if !self.must.is_empty() {
            bool_query["must"] = json!(self.must);
        }

        if !self.filter.is_empty() {
            bool_query["filter"] = json!(self.filter);
        }

        if let Some(ref range) = self.range {
            bool_query["filter"] = if bool_query.get("filter").is_some() {
                let mut filters = self.filter.clone();
                filters.push(range.clone());
                json!(filters)
            } else {
                json!([range])
            };
        }

        json!({
            "query": {
                "bool": bool_query
            },
            "size": self.size,
            "from": self.from,
            "sort": [
                { "@timestamp": { "order": "desc" } }
            ]
        })
    }
}

#[cfg(test)]
#[path = "elasticsearch_tests.rs"]
mod tests;

//! The Kinesis Data Streams client: `PutRecord` and `PutRecords`.

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde::Deserialize;

use super::error::KinesisError;
use crate::error::{NetError, TimeoutScope, TransportKind};
use crate::http::{HttpClient, OsRandom, RandomSource, Request, RetryPolicy};
use crate::sigv4::{Credentials, SigV4Signer};

/// The most records in one `PutRecords` request.
pub const MAX_RECORDS_PER_REQUEST: usize = 500;
/// The largest record: data plus partition key, 1 MiB.
pub const MAX_RECORD_BYTES: usize = 1024 * 1024;
/// The largest `PutRecords` request: data plus partition keys, 5 MiB.
pub const MAX_REQUEST_BYTES: usize = 5 * 1024 * 1024;
/// The longest partition key, in Unicode scalar values.
pub const MAX_PARTITION_KEY_CHARS: usize = 256;
/// The largest answer accepted from the service.
const MAX_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;
/// The JSON protocol's target prefix.
const TARGET_PREFIX: &str = "Kinesis_20131202.";
/// The content type of the Kinesis JSON protocol.
const CONTENT_TYPE: &str = "application/x-amz-json-1.1";

/// One record to write.
///
/// ```
/// use legalis_net::kinesis::KinesisRecord;
///
/// let record = KinesisRecord::new("statute-42", b"{\"amended\":true}".to_vec());
/// assert_eq!(record.partition_key(), "statute-42");
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct KinesisRecord {
    partition_key: String,
    data: Vec<u8>,
    explicit_hash_key: Option<String>,
}

impl fmt::Debug for KinesisRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KinesisRecord")
            .field("partition_key", &self.partition_key)
            .field("data_len", &self.data.len())
            .field("explicit_hash_key", &self.explicit_hash_key)
            .finish()
    }
}

impl KinesisRecord {
    /// A record routed by the MD5 hash of `partition_key` (computed by the
    /// service).
    pub fn new(partition_key: impl Into<String>, data: impl Into<Vec<u8>>) -> Self {
        Self {
            partition_key: partition_key.into(),
            data: data.into(),
            explicit_hash_key: None,
        }
    }

    /// Route by this hash key (a decimal number below 2^128) instead of
    /// the partition key's hash.
    pub fn explicit_hash_key(mut self, key: impl Into<String>) -> Self {
        self.explicit_hash_key = Some(key.into());
        self
    }

    /// The partition key.
    pub fn partition_key(&self) -> &str {
        &self.partition_key
    }

    /// The data.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The explicit hash key.
    pub fn explicit_hash_key_value(&self) -> Option<&str> {
        self.explicit_hash_key.as_deref()
    }

    /// The size counted against the service limits.
    fn size(&self) -> usize {
        self.data.len() + self.partition_key.len()
    }

    fn validate(&self) -> Result<(), KinesisError> {
        let chars = self.partition_key.chars().count();
        if chars == 0 || chars > MAX_PARTITION_KEY_CHARS {
            return Err(KinesisError::invalid(format!(
                "a partition key must have 1 to {MAX_PARTITION_KEY_CHARS} characters, not {chars}"
            )));
        }
        if self.size() > MAX_RECORD_BYTES {
            return Err(KinesisError::invalid(format!(
                "a record of {} bytes (data and partition key) exceeds {MAX_RECORD_BYTES}",
                self.size()
            )));
        }
        if let Some(key) = &self.explicit_hash_key
            && !valid_hash_key(key)
        {
            return Err(KinesisError::invalid(
                "an explicit hash key must be a decimal number from 0 to 2^128 - 1",
            ));
        }
        Ok(())
    }

    fn json(&self) -> serde_json::Value {
        let mut value = serde_json::json!({
            "Data": B64.encode(&self.data),
            "PartitionKey": self.partition_key,
        });
        if let (Some(key), Some(map)) = (&self.explicit_hash_key, value.as_object_mut()) {
            map.insert("ExplicitHashKey".to_string(), serde_json::json!(key));
        }
        value
    }
}

fn valid_hash_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 39
        && key.bytes().all(|b| b.is_ascii_digit())
        && key.parse::<u128>().is_ok()
}

/// Where a record was written.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PutRecordOutput {
    /// The shard.
    shard_id: String,
    /// The sequence number within the shard.
    sequence_number: String,
    /// `KMS` when the stream encrypts records, `NONE` or absent otherwise.
    encryption_type: Option<String>,
}

impl PutRecordOutput {
    /// The shard.
    pub fn shard_id(&self) -> &str {
        &self.shard_id
    }

    /// The sequence number within the shard.
    pub fn sequence_number(&self) -> &str {
        &self.sequence_number
    }

    /// `KMS` when the stream encrypts records, `NONE` or absent otherwise.
    pub fn encryption_type(&self) -> Option<&str> {
        self.encryption_type.as_deref()
    }
}

/// The outcome of [`KinesisClient::put_records`]: one result per record,
/// in the order given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutRecordsOutput {
    results: Vec<Result<PutRecordOutput, KinesisError>>,
    retried: usize,
}

impl PutRecordsOutput {
    /// The result of every record, in input order.
    pub fn results(&self) -> &[Result<PutRecordOutput, KinesisError>] {
        &self.results
    }

    /// Take the results.
    pub fn into_results(self) -> Vec<Result<PutRecordOutput, KinesisError>> {
        self.results
    }

    /// How many records finally failed.
    pub fn failed_count(&self) -> usize {
        self.results.iter().filter(|r| r.is_err()).count()
    }

    /// Whether every record was written.
    pub fn is_complete(&self) -> bool {
        self.failed_count() == 0
    }

    /// How many record retries were made (after per-record throttling or
    /// internal failures).
    pub fn retried_records(&self) -> usize {
        self.retried
    }
}

/// Builder of a [`KinesisClient`].
pub struct KinesisClientBuilder {
    region: String,
    credentials: Credentials,
    endpoint: Option<String>,
    allow_http: bool,
    http: Option<HttpClient>,
    retry: RetryPolicy,
    retry_ambiguous: bool,
    max_request_bytes: usize,
    random: Arc<dyn RandomSource>,
}

impl fmt::Debug for KinesisClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KinesisClientBuilder")
            .field("region", &self.region)
            .field("credentials", &self.credentials)
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl KinesisClientBuilder {
    /// The endpoint (default `https://kinesis.<region>.amazonaws.com`;
    /// FIPS, VPC or emulator endpoints go here).
    pub fn endpoint(mut self, url: impl Into<String>) -> Self {
        self.endpoint = Some(url.into().trim_end_matches('/').to_string());
        self
    }

    /// Allow an `http://` endpoint (emulators on a loopback address). The
    /// signature still protects the request against modification, but the
    /// records travel in clear text.
    pub fn allow_plain_http(mut self, allow: bool) -> Self {
        self.allow_http = allow;
        self
    }

    /// The HTTP client (its TLS options, timeouts and clock); by default
    /// one built from [`crate::HttpClientOptions::new`]. Redirects are
    /// never followed.
    pub fn http_client(mut self, http: HttpClient) -> Self {
        self.http = Some(http);
        self
    }

    /// How often throttled or internally failed records (and whole
    /// requests refused for throttling) are retried, and the pauses
    /// between (default [`RetryPolicy::new`]).
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// Retry requests whose outcome is unknown (a connection lost after
    /// the request was sent, a 5xx answer). Off by default: such a retry
    /// can write records twice, so [`KinesisError::OutcomeUnknown`] is
    /// returned instead. Turn it on when consumers deduplicate.
    pub fn retry_ambiguous(mut self, retry: bool) -> Self {
        self.retry_ambiguous = retry;
        self
    }

    /// A lower request-size limit than the service's 5 MiB.
    pub fn max_request_bytes(mut self, bytes: usize) -> Self {
        self.max_request_bytes = bytes.clamp(1, MAX_REQUEST_BYTES);
        self
    }

    /// The random source for retry jitter.
    pub fn random(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
        self
    }

    /// Build the client.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for empty credentials or region;
    /// [`KinesisError::InvalidRequest`] for an `http://` endpoint without
    /// [`Self::allow_plain_http`] or a malformed endpoint; HTTP client
    /// construction errors.
    pub fn build(self) -> Result<KinesisClient, NetError> {
        let signer = SigV4Signer::new(self.credentials, &self.region, "kinesis")?;
        let endpoint = self
            .endpoint
            .unwrap_or_else(|| format!("https://kinesis.{}.amazonaws.com", self.region));
        let url = reqwest::Url::parse(&endpoint)
            .map_err(|e| KinesisError::invalid(format!("the endpoint: {e}")))?;
        match url.scheme() {
            "https" => {}
            "http" if self.allow_http => {}
            "http" => {
                return Err(KinesisError::invalid(
                    "a plain-http endpoint needs allow_plain_http(true)",
                )
                .into());
            }
            other => {
                return Err(
                    KinesisError::invalid(format!("unsupported endpoint scheme {other}")).into(),
                );
            }
        }
        if url.path() != "/" || url.query().is_some() {
            return Err(KinesisError::invalid("the endpoint must not have a path or query").into());
        }
        let http = match self.http {
            Some(http) => http.without_redirects()?,
            None => HttpClient::new(&crate::HttpClientOptions::new())?.without_redirects()?,
        };
        Ok(KinesisClient {
            inner: Arc::new(Inner {
                http,
                signer: Arc::new(signer),
                url: format!("{endpoint}/"),
                retry: self.retry,
                retry_ambiguous: self.retry_ambiguous,
                max_request_bytes: self.max_request_bytes,
                random: self.random,
            }),
        })
    }
}

struct Inner {
    http: HttpClient,
    signer: Arc<SigV4Signer>,
    url: String,
    retry: RetryPolicy,
    retry_ambiguous: bool,
    max_request_bytes: usize,
    random: Arc<dyn RandomSource>,
}

/// An Amazon Kinesis Data Streams producer client.
///
/// Requests are signed with [`crate::sigv4`] (service `kinesis`) and sent
/// with [`HttpClient`], never following redirects.
#[derive(Clone)]
pub struct KinesisClient {
    inner: Arc<Inner>,
}

impl fmt::Debug for KinesisClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KinesisClient")
            .field("url", &self.inner.url)
            .field("region", &self.inner.signer.region())
            .finish_non_exhaustive()
    }
}

/// How one HTTP exchange ended.
enum Exchange {
    Answer(serde_json::Value),
    /// Refused for throttling: nothing was written; may be retried.
    Throttled(KinesisError),
    /// Possibly applied.
    Ambiguous(String),
    /// Not sent at all (connection failure): may be retried.
    NotSent(NetError),
    Fatal(NetError),
}

fn is_throttling(code: &str) -> bool {
    matches!(
        code,
        "ProvisionedThroughputExceededException"
            | "LimitExceededException"
            | "ThrottlingException"
            | "KMSThrottlingException"
    )
}

/// Per-record codes worth retrying: the record was not written.
fn is_retriable_record(code: &str) -> bool {
    matches!(
        code,
        "ProvisionedThroughputExceededException" | "InternalFailure"
    )
}

fn stream_field(stream: &str) -> (&'static str, &str) {
    if stream.starts_with("arn:") {
        ("StreamARN", stream)
    } else {
        ("StreamName", stream)
    }
}

fn check_stream(stream: &str) -> Result<(), KinesisError> {
    let valid_name = !stream.is_empty()
        && stream.len() <= 128
        && stream
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
    let valid_arn = stream.starts_with("arn:") && stream.len() <= 2048 && stream.is_ascii();
    if valid_name || valid_arn {
        Ok(())
    } else {
        Err(KinesisError::invalid(format!(
            "{stream:?} is neither a stream name nor a stream ARN"
        )))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PutRecordAnswer {
    shard_id: String,
    sequence_number: String,
    #[serde(default)]
    encryption_type: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RecordAnswer {
    #[serde(default)]
    shard_id: Option<String>,
    #[serde(default)]
    sequence_number: Option<String>,
    #[serde(default)]
    error_code: Option<String>,
    #[serde(default)]
    error_message: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PutRecordsAnswer {
    #[serde(default)]
    failed_record_count: Option<u64>,
    records: Vec<RecordAnswer>,
    #[serde(default)]
    encryption_type: Option<String>,
}

impl KinesisClient {
    /// A builder for `region` with these credentials.
    pub fn builder(region: impl Into<String>, credentials: Credentials) -> KinesisClientBuilder {
        KinesisClientBuilder {
            region: region.into(),
            credentials,
            endpoint: None,
            allow_http: false,
            http: None,
            retry: RetryPolicy::new(),
            retry_ambiguous: false,
            max_request_bytes: MAX_REQUEST_BYTES,
            random: Arc::new(OsRandom),
        }
    }

    async fn exchange(&self, action: &str, body: &serde_json::Value) -> Exchange {
        let bytes = match serde_json::to_vec(body) {
            Ok(bytes) => bytes,
            Err(e) => return Exchange::Fatal(KinesisError::invalid(e.to_string()).into()),
        };
        let request = Request::post(&self.inner.url)
            .and_then(|r| r.header("x-amz-target", &format!("{TARGET_PREFIX}{action}")))
            .and_then(|r| r.body(bytes, CONTENT_TYPE))
            .map(|r| {
                r.signer(self.inner.signer.clone())
                    .retry_policy(RetryPolicy::no_retries())
                    .max_response_bytes(MAX_RESPONSE_BYTES)
            });
        let request = match request {
            Ok(request) => request,
            Err(e) => return Exchange::Fatal(e),
        };
        let response = match self.inner.http.send_any_status(request).await {
            Ok(response) => response,
            Err(error) => {
                return match &error {
                    NetError::Transport {
                        kind:
                            TransportKind::Connect | TransportKind::Tls | TransportKind::KeyExchange,
                        ..
                    } => Exchange::NotSent(error),
                    NetError::Transport { .. }
                    | NetError::Timeout {
                        scope: TimeoutScope::Attempt | TimeoutScope::Total,
                        ..
                    } => Exchange::Ambiguous(error.to_string()),
                    _ => Exchange::Fatal(error),
                };
            }
        };
        let status = response.status();
        let json: Option<serde_json::Value> = serde_json::from_slice(response.body()).ok();
        if (200..300).contains(&status) {
            return match json {
                Some(value) => Exchange::Answer(value),
                None => Exchange::Fatal(KinesisError::malformed("the answer is not JSON").into()),
            };
        }
        let field = |name: &str| {
            json.as_ref()
                .and_then(|v| v.get(name).or_else(|| v.get(name.to_lowercase())))
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
        };
        let code = field("__type")
            .map(|t| t.rsplit('#').next().unwrap_or_default().to_string())
            .or_else(|| {
                response
                    .header("x-amzn-errortype")
                    .map(|t| t.split(':').next().unwrap_or_default().to_string())
            })
            .unwrap_or_else(|| format!("HTTP{status}"));
        let message = field("message").unwrap_or_default();
        let error = KinesisError::Service {
            status,
            code: code.clone(),
            message,
        };
        if is_throttling(&code) {
            Exchange::Throttled(error)
        } else if status >= 500 {
            Exchange::Ambiguous(error.to_string())
        } else {
            Exchange::Fatal(error.into())
        }
    }

    fn may_retry(&self, attempt: u32, started: Instant) -> bool {
        let policy = &self.inner.retry;
        if attempt >= policy.max_attempts_value() {
            return false;
        }
        policy.max_elapsed_value().is_none_or(|limit| {
            self.inner
                .http
                .clock()
                .now()
                .saturating_duration_since(started)
                < limit
        })
    }

    async fn pause(&self, attempt: u32) {
        let delay = self
            .inner
            .retry
            .backoff_delay(attempt, self.inner.random.as_ref());
        self.inner.http.clock().sleep(delay).await;
    }

    /// Send one request, retrying what can be retried; `Ok` carries the
    /// successful answer.
    async fn call(
        &self,
        action: &str,
        stream: &str,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, NetError> {
        let started = self.inner.http.clock().now();
        let mut attempt = 0;
        loop {
            attempt += 1;
            let retry = match self.exchange(action, body).await {
                Exchange::Answer(value) => return Ok(value),
                Exchange::Fatal(error) => return Err(error),
                Exchange::Throttled(error) => Err(NetError::from(error)),
                Exchange::NotSent(error) => Err(error),
                Exchange::Ambiguous(reason) if self.inner.retry_ambiguous => {
                    Err(KinesisError::OutcomeUnknown {
                        stream: stream.to_string(),
                        reason,
                    }
                    .into())
                }
                Exchange::Ambiguous(reason) => {
                    return Err(KinesisError::OutcomeUnknown {
                        stream: stream.to_string(),
                        reason,
                    }
                    .into());
                }
            };
            if !self.may_retry(attempt, started) {
                return retry;
            }
            self.pause(attempt).await;
        }
    }

    /// Write one record (`PutRecord`).
    ///
    /// # Errors
    ///
    /// [`KinesisError::InvalidRequest`] for a record outside the service
    /// limits (nothing is sent); [`KinesisError::Service`] when refused
    /// (throttling is retried under the retry policy first);
    /// [`KinesisError::OutcomeUnknown`] when the record may or may not
    /// have been written.
    pub async fn put_record(
        &self,
        stream: &str,
        record: &KinesisRecord,
    ) -> Result<PutRecordOutput, NetError> {
        check_stream(stream)?;
        record.validate()?;
        let mut body = record.json();
        let (field, value) = stream_field(stream);
        if let Some(map) = body.as_object_mut() {
            map.insert(field.to_string(), serde_json::json!(value));
        }
        let answer = self.call("PutRecord", stream, &body).await?;
        let parsed: PutRecordAnswer = serde_json::from_value(answer)
            .map_err(|e| KinesisError::malformed(format!("PutRecord: {e}")))?;
        Ok(PutRecordOutput {
            shard_id: parsed.shard_id,
            sequence_number: parsed.sequence_number,
            encryption_type: parsed.encryption_type,
        })
    }

    /// Write many records (`PutRecords`, split into requests of at most
    /// [`MAX_RECORDS_PER_REQUEST`] records and the request-size limit).
    /// Records refused with `ProvisionedThroughputExceededException` or
    /// `InternalFailure` are sent again, alone, under the retry policy;
    /// the per-record outcome is in the result, in input order.
    ///
    /// # Errors
    ///
    /// [`KinesisError::InvalidRequest`] when any record is outside the
    /// service limits (nothing is sent); a whole-request failure as
    /// [`Self::put_record`] when no record has an outcome yet.
    ///
    /// Once some records have an outcome, a later whole-request failure
    /// does not discard them: the call returns the output, where the
    /// records of the failed request carry its error
    /// ([`KinesisError::OutcomeUnknown`] when they may have been written,
    /// including an answer that could not be understood;
    /// [`KinesisError::Service`], [`KinesisError::RequestFailed`], ...)
    /// and the records after it carry [`KinesisError::NotSent`]. Send
    /// again only the records whose result is an error, and those with
    /// [`KinesisError::OutcomeUnknown`] only if a duplicate is acceptable.
    pub async fn put_records(
        &self,
        stream: &str,
        records: &[KinesisRecord],
    ) -> Result<PutRecordsOutput, NetError> {
        check_stream(stream)?;
        if records.is_empty() {
            return Err(KinesisError::invalid("no records").into());
        }
        for record in records {
            record.validate()?;
            if record.size() > self.inner.max_request_bytes {
                return Err(KinesisError::invalid(format!(
                    "a record of {} bytes exceeds the request limit of {}",
                    record.size(),
                    self.inner.max_request_bytes
                ))
                .into());
            }
        }
        let mut results: Vec<Option<Result<PutRecordOutput, KinesisError>>> =
            vec![None; records.len()];
        let mut retried = 0;
        let mut start = 0;
        while start < records.len() {
            let mut end = start;
            let mut bytes = 0;
            while end < records.len()
                && end - start < MAX_RECORDS_PER_REQUEST
                && bytes + records[end].size() <= self.inner.max_request_bytes
            {
                bytes += records[end].size();
                end += 1;
            }
            match self
                .put_chunk(stream, records, (start..end).collect(), &mut results)
                .await
            {
                Ok(count) => retried += count,
                Err(error) if results.iter().all(Option::is_none) => return Err(error),
                Err(error) => {
                    let failed = match error.as_kinesis() {
                        // The service answered: the records may be stored.
                        Some(KinesisError::MalformedResponse { reason }) => {
                            KinesisError::OutcomeUnknown {
                                stream: stream.to_string(),
                                reason: reason.clone(),
                            }
                        }
                        Some(e) => e.clone(),
                        None => KinesisError::RequestFailed {
                            reason: error.to_string(),
                        },
                    };
                    for slot in &mut results[start..end] {
                        if slot.is_none() {
                            *slot = Some(Err(failed.clone()));
                        }
                    }
                    for slot in &mut results[end..] {
                        *slot = Some(Err(KinesisError::NotSent {
                            reason: error.to_string(),
                        }));
                    }
                    break;
                }
            }
            start = end;
        }
        let results = results
            .into_iter()
            .map(|r| {
                r.unwrap_or_else(|| Err(KinesisError::malformed("a record without an outcome")))
            })
            .collect();
        Ok(PutRecordsOutput { results, retried })
    }

    async fn put_chunk(
        &self,
        stream: &str,
        records: &[KinesisRecord],
        mut pending: Vec<usize>,
        results: &mut [Option<Result<PutRecordOutput, KinesisError>>],
    ) -> Result<usize, NetError> {
        let started = self.inner.http.clock().now();
        let mut attempt = 0;
        let mut retried = 0;
        let (field, value) = stream_field(stream);
        loop {
            attempt += 1;
            let entries: Vec<serde_json::Value> =
                pending.iter().map(|&i| records[i].json()).collect();
            let body = serde_json::json!({ field: value, "Records": entries });
            let answer = self.call("PutRecords", stream, &body).await?;
            let parsed: PutRecordsAnswer = serde_json::from_value(answer)
                .map_err(|e| KinesisError::malformed(format!("PutRecords: {e}")))?;
            if parsed.records.len() != pending.len() {
                return Err(KinesisError::malformed(format!(
                    "{} results for {} records",
                    parsed.records.len(),
                    pending.len()
                ))
                .into());
            }
            let failed = parsed
                .records
                .iter()
                .filter(|r| r.error_code.is_some())
                .count();
            if parsed
                .failed_record_count
                .is_some_and(|n| n != failed as u64)
            {
                return Err(KinesisError::malformed(
                    "FailedRecordCount does not match the records",
                )
                .into());
            }
            let can_retry = self.may_retry(attempt, started);
            let mut again = Vec::new();
            for (&index, answer) in pending.iter().zip(parsed.records) {
                let outcome = match (answer.error_code, answer.shard_id, answer.sequence_number) {
                    (None, Some(shard_id), Some(sequence_number)) => Ok(PutRecordOutput {
                        shard_id,
                        sequence_number,
                        encryption_type: parsed.encryption_type.clone(),
                    }),
                    (Some(code), _, _) => {
                        if can_retry && is_retriable_record(&code) {
                            again.push(index);
                            continue;
                        }
                        Err(KinesisError::RecordFailed {
                            code,
                            message: answer.error_message.unwrap_or_default(),
                        })
                    }
                    _ => {
                        return Err(KinesisError::malformed(
                            "a record result with neither a sequence number nor an error",
                        )
                        .into());
                    }
                };
                results[index] = Some(outcome);
            }
            if again.is_empty() {
                return Ok(retried);
            }
            retried += again.len();
            pending = again;
            self.pause(attempt).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn hash_keys_are_decimal_and_below_2_pow_128() {
        assert!(valid_hash_key("0"));
        assert!(valid_hash_key(&u128::MAX.to_string()));
        assert!(!valid_hash_key("340282366920938463463374607431768211456"));
        assert!(!valid_hash_key("-1"));
        assert!(!valid_hash_key("+1"));
        assert!(!valid_hash_key(""));
    }

    #[test]
    fn stream_names_and_arns() {
        assert!(check_stream("statute-events_1.v2").is_ok());
        assert!(check_stream("arn:aws:kinesis:eu-west-1:123456789012:stream/s").is_ok());
        assert!(check_stream("").is_err());
        assert!(check_stream("a b").is_err());
        assert!(check_stream(&"s".repeat(129)).is_err());
        assert_eq!(stream_field("arn:aws:kinesis:x").0, "StreamARN");
        assert_eq!(stream_field("s").0, "StreamName");
    }

    proptest! {
        #[test]
        fn answers_never_panic(data in proptest::collection::vec(any::<u8>(), 0..300)) {
            if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&data) {
                let _ = serde_json::from_value::<PutRecordsAnswer>(value.clone());
                let _ = serde_json::from_value::<PutRecordAnswer>(value);
            }
        }

        #[test]
        fn record_answers_never_panic(
            failed in proptest::option::of(any::<u64>()),
            codes in proptest::collection::vec(proptest::option::of("[A-Za-z]{0,12}"), 0..8),
        ) {
            let records: Vec<serde_json::Value> = codes
                .iter()
                .map(|c| match c {
                    Some(code) => serde_json::json!({ "ErrorCode": code }),
                    None => serde_json::json!({ "ShardId": "s", "SequenceNumber": "1" }),
                })
                .collect();
            let value = serde_json::json!({ "FailedRecordCount": failed, "Records": records });
            let _ = serde_json::from_value::<PutRecordsAnswer>(value);
        }
    }
}

#[cfg(test)]
mod mutation_tests {
    use super::*;
    use proptest::prelude::*;

    fn samples() -> Vec<Vec<u8>> {
        [
            &br#"{"ShardId":"shardId-000000000001","SequenceNumber":"49590338271490256608559692538361571095921575989136588818","EncryptionType":"KMS"}"#[..],
            br#"{"FailedRecordCount":1,"Records":[{"ShardId":"shardId-000000000000","SequenceNumber":"4959"},{"ErrorCode":"ProvisionedThroughputExceededException","ErrorMessage":"Rate exceeded for shard \u00e9"}],"EncryptionType":"NONE"}"#,
        ]
        .iter()
        .map(|s| s.to_vec())
        .collect()
    }

    fn parse(data: &[u8]) {
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(data) {
            if let Ok(answer) = serde_json::from_value::<PutRecordsAnswer>(value.clone()) {
                let failed = answer
                    .records
                    .iter()
                    .filter(|r| r.error_code.as_deref().is_some_and(is_retriable_record))
                    .count();
                let _ = answer.failed_record_count.map(|n| n == failed as u64);
            }
            let _ = serde_json::from_value::<PutRecordAnswer>(value);
        }
    }

    /// Every truncation, bit flip and number edit of valid `PutRecord` and
    /// `PutRecords` answers returns.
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
        fn structurally_mutated_answers_never_panic(
            data in crate::fuzz_support::one_mutated_text(samples()),
        ) {
            parse(&data);
        }
    }
}

//! The object-store side of [`super::S3Storage`]: the client on its worker
//! thread, reading every record object, and conditional appends.

use super::{
    Index, Inner, MAX_APPEND_ATTEMPTS, S3_RECORD_FORMAT, S3_RECORD_VERSION, S3Config,
    S3StorageOptions,
};
use crate::bridge::Worker;
use crate::storage::{Link, StorageFault};
use crate::{AuditError, AuditRecord, AuditResult};
use legalis_net::NetError;
use legalis_net::blob::{BlobClient, BlobConfig, BlobError, S3Settings};
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
struct ObjectOut<'a> {
    format: &'static str,
    version: u32,
    seq: u64,
    record: &'a AuditRecord,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ObjectIn {
    format: String,
    version: u32,
    seq: u64,
    record: AuditRecord,
}

fn store_error(what: &str, err: NetError) -> AuditError {
    AuditError::StorageError(format!("S3 storage: {what}: {err}"))
}

pub(super) fn start(
    config: &S3Config,
    options: S3StorageOptions,
) -> AuditResult<Worker<BlobClient>> {
    let path_style = options.path_style.unwrap_or_else(|| {
        !config
            .endpoint
            .trim_end_matches('/')
            .ends_with(".amazonaws.com")
    });
    let mut settings = S3Settings::new(
        &config.endpoint,
        &config.region,
        &config.bucket,
        &config.access_key,
        &config.secret_key,
    )
    .path_style(path_style);
    if let Some(timeout) = options.attempt_timeout {
        settings = settings.timeout(timeout);
    }
    let mut builder = BlobClient::builder(BlobConfig::s3(settings));
    if let Some(http) = options.http_options {
        builder = builder.http_options(http);
    }
    if let Some(policy) = options.retry_policy {
        builder = builder.retry_policy(policy);
    }
    let client = builder
        .build()
        .map_err(|e| store_error("building the client", e))?;
    Worker::start("legalis-audit-s3", move || async move { Ok(client) })
}

/// The position encoded in `key`, if it is a record key of this store.
fn parse_key(config: &S3Config, key: &str) -> Option<u64> {
    let digits = key
        .strip_prefix(&config.records_prefix())?
        .strip_suffix(".json")?;
    if digits.len() != 20 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn decode(bytes: &[u8], seq: u64) -> Result<AuditRecord, String> {
    let object: ObjectIn = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if object.format != S3_RECORD_FORMAT {
        return Err(format!("unknown format {:?}", object.format));
    }
    if object.version != S3_RECORD_VERSION {
        return Err(format!("unsupported version {}", object.version));
    }
    if object.seq != seq {
        return Err(format!(
            "the object says position {}, its key says {seq}",
            object.seq
        ));
    }
    Ok(object.record)
}

fn encode(record: &AuditRecord, seq: u64) -> AuditResult<Vec<u8>> {
    serde_json::to_vec(&ObjectOut {
        format: S3_RECORD_FORMAT,
        version: S3_RECORD_VERSION,
        seq,
        record,
    })
    .map_err(|e| AuditError::StorageError(format!("S3 storage: encoding a record: {e}")))
}

/// Lists and reads every record object into a new index, replacing the
/// old one only on success.
pub(super) fn reload(config: &S3Config, inner: &mut Inner) -> AuditResult<()> {
    let prefix = config.records_prefix();
    let keys = inner.worker.call(move |client| {
        Box::pin(async move {
            client
                .list(&prefix)
                .await
                .map_err(|e| store_error("listing the records", e))
        })
    })?;
    let mut index = Index::default();
    let mut positions: Vec<(u64, String)> = Vec::new();
    for key in keys {
        match parse_key(config, &key) {
            Some(seq) => positions.push((seq, key)),
            None => index.faults.push(StorageFault::new(
                key,
                "an object that is not a record of this trail",
            )),
        }
    }
    positions.sort_unstable();
    let mut expected = 0u64;
    for (seq, key) in positions {
        if seq != expected {
            index.faults.push(StorageFault::new(
                config.record_key(expected),
                format!(
                    "positions {expected} to {} are missing",
                    seq.saturating_sub(1)
                ),
            ));
        }
        expected = seq.saturating_add(1);
        let fetch = key.clone();
        let bytes = inner.worker.call(move |client| {
            Box::pin(async move {
                client
                    .get(&fetch)
                    .await
                    .map_err(|e| store_error("reading a record", e))
            })
        })?;
        match decode(&bytes, seq) {
            Ok(record) => index.push(record),
            Err(reason) => index.faults.push(StorageFault::new(key, reason)),
        }
    }
    index.next_seq = expected;
    inner.index = index;
    Ok(())
}

enum Put {
    Stored,
    Exists,
    Unknown(String),
}

/// Whether a failed put may have been processed. Unlike
/// [`NetError::is_outcome_unknown`], every server error counts: checking
/// whether the object is there costs one request.
fn outcome_unknown(err: &NetError) -> bool {
    err.is_outcome_unknown() || err.status().is_some_and(|s| (500..=599).contains(&s))
}

fn put(inner: &Inner, key: String, body: Vec<u8>) -> AuditResult<Put> {
    inner.worker.call(move |client| {
        Box::pin(async move {
            match client.put_if_absent(&key, body).await {
                Ok(()) => Ok(Put::Stored),
                Err(e) if matches!(e.as_blob(), Some(BlobError::AlreadyExists { .. })) => {
                    Ok(Put::Exists)
                }
                Err(e) if outcome_unknown(&e) => Ok(Put::Unknown(e.to_string())),
                Err(e) => Err(store_error("writing a record", e)),
            }
        })
    })
}

/// Whether the object at `key` holds exactly `record` at `seq`.
fn holds(inner: &Inner, key: String, record: &AuditRecord, seq: u64) -> AuditResult<bool> {
    let bytes = inner.worker.call(move |client| {
        Box::pin(async move {
            client
                .get(&key)
                .await
                .map_err(|e| store_error("reading a record", e))
        })
    })?;
    Ok(decode(&bytes, seq)
        .is_ok_and(|stored| stored.id == record.id && stored.record_hash == record.record_hash))
}

pub(super) fn append(
    config: &S3Config,
    inner: &mut Inner,
    mut record: AuditRecord,
    link: &Link,
) -> AuditResult<AuditRecord> {
    for _ in 0..MAX_APPEND_ATTEMPTS {
        if let Some(fault) = inner.index.faults.first() {
            return Err(AuditError::StorageError(format!(
                "S3 storage: appends are refused while the store has faults ({fault})"
            )));
        }
        if inner.index.by_id.contains_key(&record.id) {
            return Err(AuditError::StorageError(format!(
                "S3 storage: record {} is already stored",
                record.id
            )));
        }
        match link {
            Link::AsIs => {}
            Link::Last => record.try_relink(inner.index.head())?,
            Link::Scope(scope) => {
                record.try_relink(scope.head(inner.index.records.iter().rev())?)?;
            }
        }
        let seq = inner.index.next_seq;
        let key = config.record_key(seq);
        match put(inner, key.clone(), encode(&record, seq)?)? {
            Put::Stored => {
                inner.index.push(record.clone());
                inner.index.next_seq = seq.saturating_add(1);
                return Ok(record);
            }
            Put::Exists => {
                // Our own earlier attempt (a retried request), or another
                // writer: only the first is a success.
                if holds(inner, key, &record, seq)? {
                    inner.index.push(record.clone());
                    inner.index.next_seq = seq.saturating_add(1);
                    return Ok(record);
                }
                reload(config, inner)?;
                if matches!(link, Link::AsIs) {
                    return Err(AuditError::StorageError(format!(
                        "S3 storage: another writer stored position {seq} first; \
                         the record links to the old head and was not written"
                    )));
                }
            }
            Put::Unknown(reason) => {
                inner.index.uncertain = true;
                return Err(AuditError::outcome_unknown(format!(
                    "S3 storage: writing record {} at position {seq}: {reason}",
                    record.id
                )));
            }
        }
    }
    Err(AuditError::StorageError(format!(
        "S3 storage: other writers took the next position {MAX_APPEND_ATTEMPTS} times; \
         record {} was not written",
        record.id
    )))
}

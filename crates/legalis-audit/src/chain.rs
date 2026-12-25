//! The hash chain of audit records.
//!
//! # Record hash (current format)
//!
//! `record_hash` is `sha256:<64 hex digits>`: the legalis-crypto
//! [`canonical_digest_with`] (a domain-separated, length-prefixed SHA-256
//! transcript over the RFC 8785 canonical JSON) under the domain
//! [`RECORD_HASH_DOMAIN`] of every field of the record except `record_hash`
//! itself: `id`, `timestamp` (RFC 3339 with full sub-second precision),
//! `event_type`, `actor`, `statute_id`, `subject_id`, `context`, `result`
//! and `previous_hash`. Changing any field, including the actor and the
//! context, changes the digest. Because the digest covers `previous_hash`,
//! changing, removing, inserting or reordering a record breaks the link of
//! every later record.
//!
//! A chain proves the order and integrity of the records that are present.
//! It cannot by itself detect that the newest records were cut off: anchor
//! the head (a signature, a time-stamp, a published checkpoint) for that.
//!
//! # Records written by 0.1.6 (legacy, NOT tamper-proof)
//!
//! Releases up to 0.1.6 stored a 64-bit polynomial hash (`h = h * 31 + b`)
//! in bare hexadecimal, over the id, the timestamp in whole seconds, the
//! statute id, the subject id, the previous hash and the result. It is not a
//! cryptographic hash: anyone who edits a record can recompute it, and it
//! never covered the event type, the actor or the context. Such records do
//! not pass [`verify_chain`] or [`crate::AuditRecord::verify`].
//! [`verify_chain_legacy_v016`] checks them read-only (and reports how many
//! there are), and [`migrate_chain`] re-seals a log in the current format
//! after that check. Legacy records may only precede current ones: a legacy
//! record after a current one breaks the chain, so the legacy scheme cannot
//! be used to rewrite the newer part of a log.
//!
//! 0.1.6 serialised the result's parameter maps in the unspecified iteration
//! order of a `HashMap`, so the legacy check tries every order of each map
//! (at most [`MAX_LEGACY_ORDERINGS`] combinations in total; a record with
//! more is reported as unverifiable, never as valid).

use crate::contexts::RECORD_HASH_DOMAIN;
use crate::{
    Actor, AuditError, AuditRecord, AuditResult, DecisionContext, DecisionResult, EventType,
};
use chrono::{DateTime, Utc};
use legalis_crypto::canonical::canonical_digest_with;
use legalis_crypto::hash::{HashAlgorithm, PrefixedDigest};
use serde::Serialize;
use std::collections::HashMap;
use uuid::Uuid;

/// The algorithm of every record hash this release writes.
pub const RECORD_HASH_ALGORITHM: HashAlgorithm = HashAlgorithm::Sha256;

/// The most parameter orderings the legacy check tries for one record.
pub const MAX_LEGACY_ORDERINGS: usize = 40_320;

/// Deepest nesting of `DecisionResult::Overridden` the legacy check follows.
const MAX_LEGACY_RESULT_DEPTH: usize = 64;

/// The fields covered by the record hash (everything but `record_hash`).
#[derive(Serialize)]
struct HashView<'a> {
    id: &'a Uuid,
    timestamp: &'a DateTime<Utc>,
    event_type: &'a EventType,
    actor: &'a Actor,
    statute_id: &'a str,
    subject_id: &'a Uuid,
    context: &'a DecisionContext,
    result: &'a DecisionResult,
    previous_hash: Option<&'a str>,
}

fn hash_view(record: &AuditRecord) -> HashView<'_> {
    HashView {
        id: &record.id,
        timestamp: &record.timestamp,
        event_type: &record.event_type,
        actor: &record.actor,
        statute_id: &record.statute_id,
        subject_id: &record.subject_id,
        context: &record.context,
        result: &record.result,
        previous_hash: record.previous_hash.as_deref(),
    }
}

/// The current-format hash of `record` with `algorithm`.
fn record_digest(record: &AuditRecord, algorithm: HashAlgorithm) -> AuditResult<PrefixedDigest> {
    canonical_digest_with(algorithm, RECORD_HASH_DOMAIN, &hash_view(record)).map_err(|e| {
        AuditError::InvalidRecord(format!(
            "record {} cannot be hashed (canonical encoding failed): {e}",
            record.id
        ))
    })
}

/// Computes the current-format record hash (`sha256:<hex>`) of `record`.
///
/// # Errors
///
/// [`AuditError::InvalidRecord`] when the record cannot be canonically
/// encoded.
pub fn compute_record_hash(record: &AuditRecord) -> AuditResult<String> {
    record_digest(record, RECORD_HASH_ALGORITHM).map(|d| d.to_string())
}

/// The format of a stored record hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RecordHashFormat {
    /// `<algorithm>:<hex>` with a legalis-crypto hash algorithm.
    Current(HashAlgorithm),
    /// Bare lowercase hexadecimal of a 64-bit polynomial hash (0.1.6).
    /// Not tamper-proof.
    LegacyV016,
    /// Anything else (empty, malformed, unknown algorithm).
    Unrecognised,
}

/// Classifies a stored record hash.
#[must_use]
pub fn record_hash_format(stored: &str) -> RecordHashFormat {
    if let Ok(digest) = stored.parse::<PrefixedDigest>() {
        return RecordHashFormat::Current(digest.algorithm());
    }
    let is_hex = !stored.is_empty()
        && stored.len() <= 16
        && stored
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && (stored.len() == 1 || !stored.starts_with('0'));
    if is_hex {
        RecordHashFormat::LegacyV016
    } else {
        RecordHashFormat::Unrecognised
    }
}

/// Checks the hash of one record in the current format.
///
/// # Errors
///
/// * [`AuditError::TamperDetected`] when the stored hash does not match;
/// * [`AuditError::InvalidRecord`] whose [`AuditError::is_legacy_hash`] is
///   true for a 0.1.6 hash (check it with [`legacy_v016_hash_matches`]);
/// * [`AuditError::InvalidRecord`] for an unrecognised hash or a record that
///   cannot be encoded.
pub fn verify_record(record: &AuditRecord) -> AuditResult<()> {
    match record_hash_format(&record.record_hash) {
        RecordHashFormat::Current(algorithm) => {
            let actual = record_digest(record, algorithm)?;
            if actual.to_string() == record.record_hash {
                Ok(())
            } else {
                Err(AuditError::TamperDetected(format!(
                    "record {} has an invalid hash",
                    record.id
                )))
            }
        }
        RecordHashFormat::LegacyV016 => Err(AuditError::legacy_hash(format!(
            "record {} carries a 0.1.6 polynomial hash, which is not tamper-evident; \
             check it with verify_chain_legacy_v016 and re-seal the log with migrate_chain",
            record.id
        ))),
        RecordHashFormat::Unrecognised => Err(AuditError::InvalidRecord(format!(
            "record {} has an unrecognised record hash {:?}",
            record.id, record.record_hash
        ))),
    }
}

/// The 64-bit polynomial hash of 0.1.6 (`h = h * 31 + byte`).
#[derive(Clone, Copy)]
struct Polynomial(u64);

impl Polynomial {
    fn feed(mut self, text: &str) -> Self {
        for byte in text.bytes() {
            self.0 = self.0.wrapping_mul(31).wrapping_add(u64::from(byte));
        }
        self
    }
}

fn json_string(text: &str) -> AuditResult<String> {
    Ok(serde_json::to_string(text)?)
}

/// Collects the parameter maps of a result in serialisation order.
fn collect_maps<'a>(
    result: &'a DecisionResult,
    depth: usize,
    maps: &mut Vec<Vec<(&'a String, &'a String)>>,
) -> AuditResult<()> {
    if depth > MAX_LEGACY_RESULT_DEPTH {
        return Err(AuditError::InvalidRecord(format!(
            "legacy check: result nested deeper than {MAX_LEGACY_RESULT_DEPTH} overrides"
        )));
    }
    match result {
        DecisionResult::Deterministic { parameters, .. } => {
            let mut entries: Vec<_> = parameters.iter().collect();
            entries.sort();
            maps.push(entries);
        }
        DecisionResult::Overridden {
            original_result,
            new_result,
            ..
        } => {
            collect_maps(original_result, depth + 1, maps)?;
            collect_maps(new_result, depth + 1, maps)?;
        }
        DecisionResult::RequiresDiscretion { .. } | DecisionResult::Void { .. } => {}
    }
    Ok(())
}

/// Writes `result` the way serde_json wrote it in 0.1.6, with the entries of
/// the n-th parameter map in the order `orders[n]`.
fn write_legacy_result(
    result: &DecisionResult,
    maps: &[Vec<(&String, &String)>],
    orders: &[&[usize]],
    next_map: &mut usize,
    out: &mut String,
) -> AuditResult<()> {
    match result {
        DecisionResult::Deterministic { effect_applied, .. } => {
            let map_index = *next_map;
            *next_map += 1;
            out.push_str("{\"Deterministic\":{\"effect_applied\":");
            out.push_str(&json_string(effect_applied)?);
            out.push_str(",\"parameters\":{");
            let entries = maps
                .get(map_index)
                .ok_or_else(|| AuditError::InvalidRecord("legacy check: map index".into()))?;
            let order = orders
                .get(map_index)
                .ok_or_else(|| AuditError::InvalidRecord("legacy check: map order".into()))?;
            for (n, &i) in order.iter().enumerate() {
                let (k, v) = entries
                    .get(i)
                    .ok_or_else(|| AuditError::InvalidRecord("legacy check: entry".into()))?;
                if n > 0 {
                    out.push(',');
                }
                out.push_str(&json_string(k)?);
                out.push(':');
                out.push_str(&json_string(v)?);
            }
            out.push_str("}}}");
        }
        DecisionResult::RequiresDiscretion {
            issue,
            narrative_hint,
            assigned_to,
        } => {
            out.push_str("{\"RequiresDiscretion\":{\"issue\":");
            out.push_str(&json_string(issue)?);
            out.push_str(",\"narrative_hint\":");
            out.push_str(&serde_json::to_string(narrative_hint)?);
            out.push_str(",\"assigned_to\":");
            out.push_str(&serde_json::to_string(assigned_to)?);
            out.push_str("}}");
        }
        DecisionResult::Void { reason } => {
            out.push_str("{\"Void\":{\"reason\":");
            out.push_str(&json_string(reason)?);
            out.push_str("}}");
        }
        DecisionResult::Overridden {
            original_result,
            new_result,
            justification,
        } => {
            out.push_str("{\"Overridden\":{\"original_result\":");
            write_legacy_result(original_result, maps, orders, next_map, out)?;
            out.push_str(",\"new_result\":");
            write_legacy_result(new_result, maps, orders, next_map, out)?;
            out.push_str(",\"justification\":");
            out.push_str(&json_string(justification)?);
            out.push_str("}}");
        }
    }
    Ok(())
}

/// All permutations of `0..n` in lexicographic order.
fn permutations(n: usize) -> Vec<Vec<usize>> {
    let mut current: Vec<usize> = (0..n).collect();
    let mut all = vec![current.clone()];
    loop {
        // Next lexicographic permutation.
        let Some(i) = (1..current.len())
            .rev()
            .find(|&i| current[i - 1] < current[i])
        else {
            return all;
        };
        let pivot = i - 1;
        let Some(j) = (i..current.len())
            .rev()
            .find(|&j| current[j] > current[pivot])
        else {
            return all;
        };
        current.swap(pivot, j);
        current[i..].reverse();
        all.push(current.clone());
    }
}

/// Whether `record.record_hash` is the 0.1.6 polynomial hash of the record.
///
/// This is a read-only compatibility check. The 0.1.6 hash is NOT
/// tamper-proof: it is a 64-bit non-cryptographic hash that anyone can
/// recompute after editing a record, and it never covered the event type,
/// the actor or the context. A `true` answer only says that the record is
/// consistent with what 0.1.6 wrote.
///
/// # Errors
///
/// [`AuditError::InvalidRecord`] when the stored hash is not in the 0.1.6
/// format, or when the record's parameter maps admit more than
/// [`MAX_LEGACY_ORDERINGS`] serialisation orders (the record cannot be
/// checked; it is never reported as valid).
pub fn legacy_v016_hash_matches(record: &AuditRecord) -> AuditResult<bool> {
    if record_hash_format(&record.record_hash) != RecordHashFormat::LegacyV016 {
        return Err(AuditError::InvalidRecord(format!(
            "record {} does not carry a 0.1.6 hash",
            record.id
        )));
    }
    let Ok(stored) = u64::from_str_radix(&record.record_hash, 16) else {
        return Err(AuditError::InvalidRecord(format!(
            "record {} has a malformed 0.1.6 hash",
            record.id
        )));
    };
    let prefix = Polynomial(0)
        .feed(&record.id.to_string())
        .feed(&record.timestamp.timestamp().to_string())
        .feed(&record.statute_id)
        .feed(&record.subject_id.to_string())
        .feed(record.previous_hash.as_deref().unwrap_or(""));

    let mut maps = Vec::new();
    collect_maps(&record.result, 0, &mut maps)?;
    let mut total: usize = 1;
    for map in &maps {
        let mut count: usize = 1;
        for k in 2..=map.len() {
            count = count.saturating_mul(k);
        }
        total = total.saturating_mul(count);
        if total > MAX_LEGACY_ORDERINGS {
            return Err(AuditError::InvalidRecord(format!(
                "record {}: its parameter maps admit more than {MAX_LEGACY_ORDERINGS} \
                 serialisation orders, so its 0.1.6 hash cannot be checked",
                record.id
            )));
        }
    }
    let perms: Vec<Vec<Vec<usize>>> = maps.iter().map(|m| permutations(m.len())).collect();
    let mut choice = vec![0usize; perms.len()];
    loop {
        let orders: Vec<&[usize]> = perms
            .iter()
            .zip(&choice)
            .filter_map(|(p, &c)| p.get(c).map(Vec::as_slice))
            .collect();
        let mut json = String::new();
        let mut next_map = 0;
        write_legacy_result(&record.result, &maps, &orders, &mut next_map, &mut json)?;
        if prefix.feed(&json).0 == stored {
            return Ok(true);
        }
        // Odometer step over the orderings of every map.
        let mut position = 0;
        loop {
            let Some(slot) = choice.get_mut(position) else {
                return Ok(false);
            };
            *slot += 1;
            if perms.get(position).is_some_and(|p| *slot < p.len()) {
                break;
            }
            *slot = 0;
            position += 1;
        }
    }
}

/// The text of a JSON document in pieces, for the maps whose order 0.1.6 did
/// not fix.
enum JsonPart {
    Text(String),
    /// The members of an object, each `"key":"value"`.
    Members(Vec<String>),
}

/// Splits the JSON of `record` at the members of its string maps. The names
/// of the fields cannot occur inside a JSON string (a quote there is escaped),
/// so each name finds its field.
fn split_record_json(record: &AuditRecord) -> AuditResult<Vec<JsonPart>> {
    let mut maps: Vec<(&str, &HashMap<String, String>)> = vec![
        ("\"attributes\":{", &record.context.attributes),
        ("\"metadata\":{", &record.context.metadata),
    ];
    fn parameters<'a>(
        result: &'a DecisionResult,
        depth: usize,
        maps: &mut Vec<(&str, &'a HashMap<String, String>)>,
    ) -> AuditResult<()> {
        if depth > MAX_LEGACY_RESULT_DEPTH {
            return Err(AuditError::InvalidRecord(
                "the decision result is nested too deeply for the 0.1.6 check".into(),
            ));
        }
        match result {
            DecisionResult::Deterministic { parameters, .. } => {
                maps.push(("\"parameters\":{", parameters));
            }
            DecisionResult::Overridden {
                original_result,
                new_result,
                ..
            } => {
                parameters(original_result, depth + 1, maps)?;
                parameters(new_result, depth + 1, maps)?;
            }
            DecisionResult::RequiresDiscretion { .. } | DecisionResult::Void { .. } => {}
        }
        Ok(())
    }
    parameters(&record.result, 0, &mut maps)?;

    let json = serde_json::to_string(record)?;
    let mut rest = json.as_str();
    let mut parts = Vec::new();
    for (name, map) in maps {
        let start = rest
            .find(name)
            .map(|at| at + name.len())
            .ok_or_else(|| AuditError::InvalidRecord("legacy check: field not found".into()))?;
        // The same map instance is written in the same order every time.
        let members = serde_json::to_string(map)?;
        let inner = members.len().saturating_sub(2);
        let (text, tail) = rest.split_at(start);
        let tail = tail
            .get(inner..)
            .ok_or_else(|| AuditError::InvalidRecord("legacy check: map not found".into()))?;
        parts.push(JsonPart::Text(text.to_string()));
        parts.push(JsonPart::Members(
            map.iter()
                .map(|(k, v)| Ok(format!("{}:{}", json_string(k)?, json_string(v)?)))
                .collect::<AuditResult<_>>()?,
        ));
        rest = tail;
    }
    parts.push(JsonPart::Text(rest.to_string()));
    Ok(parts)
}

/// Whether `checksum` is the 0.1.6 polynomial (bare hex) of the JSON text of
/// `record`, with the members of its maps in any order. 0.1.6 stored it as the
/// hash of an evidence item; it covers the whole record.
///
/// # Errors
///
/// [`AuditError::InvalidRecord`] when the maps admit more than
/// [`MAX_LEGACY_ORDERINGS`] orders.
pub(crate) fn legacy_v016_json_matches(record: &AuditRecord, checksum: &str) -> AuditResult<bool> {
    let parts = split_record_json(record)?;
    let mut total: usize = 1;
    for part in &parts {
        if let JsonPart::Members(members) = part {
            for k in 2..=members.len() {
                total = total.saturating_mul(k);
            }
        }
    }
    if total > MAX_LEGACY_ORDERINGS {
        return Err(AuditError::InvalidRecord(format!(
            "record {}: its maps admit more than {MAX_LEGACY_ORDERINGS} serialisation orders, \
             so its 0.1.6 checksum cannot be checked",
            record.id
        )));
    }
    // Every reachable value of the polynomial after each part.
    let mut states = vec![Polynomial(0)];
    for part in &parts {
        states = match part {
            JsonPart::Text(text) => states.iter().map(|s| s.feed(text)).collect(),
            JsonPart::Members(members) => {
                let orders = permutations(members.len());
                let mut next = Vec::with_capacity(states.len().saturating_mul(orders.len()));
                for state in &states {
                    for order in &orders {
                        let mut value = *state;
                        for (n, member) in order.iter().filter_map(|&i| members.get(i)).enumerate()
                        {
                            if n > 0 {
                                value = value.feed(",");
                            }
                            value = value.feed(member);
                        }
                        next.push(value);
                    }
                }
                next
            }
        };
    }
    Ok(states.iter().any(|s| format!("{:x}", s.0) == checksum))
}

/// The outcome of a successful [`verify_chain`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChainReport {
    /// Number of records checked.
    pub records: usize,
    /// `record_hash` of the last record (`None` for an empty chain).
    pub head: Option<String>,
}

/// The outcome of a successful [`verify_chain_legacy_v016`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LegacyChainReport {
    /// Number of records checked.
    pub records: usize,
    /// Records whose hash is the 0.1.6 polynomial hash. Their integrity is
    /// NOT established cryptographically.
    pub legacy_records: usize,
    /// Records in the current (SHA-256) format.
    pub current_records: usize,
    /// `record_hash` of the last record (`None` for an empty chain).
    pub head: Option<String>,
}

impl LegacyChainReport {
    /// Whether every record carries a current-format hash, so that the chain
    /// is tamper-evident. `false` whenever a 0.1.6 record is present.
    #[must_use]
    pub fn is_tamper_evident(&self) -> bool {
        self.legacy_records == 0
    }
}

fn check_link(
    position: usize,
    record: &AuditRecord,
    expected_previous: Option<&str>,
) -> AuditResult<()> {
    if record.previous_hash.as_deref() == expected_previous {
        Ok(())
    } else {
        Err(AuditError::TamperDetected(format!(
            "Record {} (position {position}) has broken chain link",
            record.id
        )))
    }
}

/// Verifies a chain in the current format: every record's hash and every
/// link, starting from a first record without a previous hash.
///
/// # Errors
///
/// [`AuditError::TamperDetected`] naming the first record whose hash or link
/// does not verify; the errors of [`verify_record`] for records that are not
/// in the current format.
pub fn verify_chain(records: &[AuditRecord]) -> AuditResult<ChainReport> {
    let mut previous: Option<&str> = None;
    for (position, record) in records.iter().enumerate() {
        verify_record(record)?;
        check_link(position, record, previous)?;
        previous = Some(&record.record_hash);
    }
    Ok(ChainReport {
        records: records.len(),
        head: previous.map(str::to_owned),
    })
}

/// Verifies a chain that may begin with records written by 0.1.6.
///
/// Read-only and NOT tamper-proof for the legacy part: see the module
/// documentation. Legacy records may only precede current-format records.
///
/// # Errors
///
/// [`AuditError::TamperDetected`] naming the first record whose hash or link
/// does not verify, or a legacy record after a current one;
/// [`AuditError::InvalidRecord`] for a record whose hash format is not
/// recognised or whose legacy hash cannot be checked.
pub fn verify_chain_legacy_v016(records: &[AuditRecord]) -> AuditResult<LegacyChainReport> {
    let mut previous: Option<&str> = None;
    let mut legacy_records = 0;
    let mut current_records = 0;
    for (position, record) in records.iter().enumerate() {
        match record_hash_format(&record.record_hash) {
            RecordHashFormat::Current(_) => {
                verify_record(record)?;
                current_records += 1;
            }
            RecordHashFormat::LegacyV016 => {
                if current_records > 0 {
                    return Err(AuditError::TamperDetected(format!(
                        "Record {} (position {position}) carries a 0.1.6 hash after a \
                         current-format record",
                        record.id
                    )));
                }
                if !legacy_v016_hash_matches(record)? {
                    return Err(AuditError::TamperDetected(format!(
                        "Record {} (position {position}) does not match its 0.1.6 hash",
                        record.id
                    )));
                }
                legacy_records += 1;
            }
            RecordHashFormat::Unrecognised => {
                return Err(AuditError::InvalidRecord(format!(
                    "Record {} (position {position}) has an unrecognised record hash",
                    record.id
                )));
            }
        }
        check_link(position, record, previous)?;
        previous = Some(&record.record_hash);
    }
    Ok(LegacyChainReport {
        records: records.len(),
        legacy_records,
        current_records,
        head: previous.map(str::to_owned),
    })
}

/// A re-sealed chain produced by [`migrate_chain`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ChainMigration {
    /// The records in the same order with new `previous_hash` and
    /// `record_hash` values; every other field is unchanged.
    pub records: Vec<AuditRecord>,
    /// What was done.
    pub report: ChainMigrationReport,
}

/// What [`migrate_chain`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChainMigrationReport {
    /// Number of records re-sealed.
    pub records: usize,
    /// How many of them carried a 0.1.6 hash before.
    pub legacy_records: usize,
    /// Head of the chain before (`None` for an empty chain). Keep it: it is
    /// the only link between the re-sealed log and the old one.
    pub old_head: Option<String>,
    /// Head of the re-sealed chain.
    pub new_head: Option<String>,
}

/// Re-seals a log in the current format.
///
/// The chain is first checked with [`verify_chain_legacy_v016`]; a broken
/// chain is refused, so migration never launders a tampered log. Every
/// record is then re-linked and re-hashed in order (a chain that is already
/// entirely current comes out unchanged).
///
/// The guarantee of the re-sealed log for records that carried a 0.1.6
/// hash is only as good as the 0.1.6 hash was: from the migration on, any
/// change is detected; before it, it was not.
///
/// # Errors
///
/// The errors of [`verify_chain_legacy_v016`], and of hashing.
pub fn migrate_chain(records: &[AuditRecord]) -> AuditResult<ChainMigration> {
    let check = verify_chain_legacy_v016(records)?;
    let mut previous: Option<String> = None;
    let mut sealed = Vec::with_capacity(records.len());
    for record in records {
        let mut record = record.clone();
        record.previous_hash = previous.take();
        record.record_hash = compute_record_hash(&record)?;
        previous = Some(record.record_hash.clone());
        sealed.push(record);
    }
    Ok(ChainMigration {
        report: ChainMigrationReport {
            records: sealed.len(),
            legacy_records: check.legacy_records,
            old_head: check.head,
            new_head: previous,
        },
        records: sealed,
    })
}

#[cfg(test)]
#[path = "chain_tests.rs"]
pub(crate) mod tests;

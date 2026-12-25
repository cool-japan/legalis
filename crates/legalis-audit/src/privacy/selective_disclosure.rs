//! Selective Disclosure for audit trails.
//!
//! Reveals chosen fields of an audit record while the other fields stay
//! hidden behind salted hash commitments. Two ways are offered:
//!
//! # Commit, then reveal ([`SelectiveDisclosure::commit_record`])
//!
//! The holder of a secret commitment key (at least
//! [`MIN_COMMITMENT_KEY_LEN`] bytes) publishes a [`CommittedRecord`]: for
//! each of the record fields [`FIELD_NAMES`] the commitment
//! `sdc1:<hex>`, the canonical digest (RFC 8785 JSON in a length-prefixed
//! SHA-256 transcript, domain [`SELECTIVE_DISCLOSURE_FIELD_DOMAIN`]) of the
//! record id, the field name, a 256-bit salt and the field value. The salt
//! of each field is HMAC-SHA-256 under the commitment key of the record id
//! and field name ([`SELECTIVE_DISCLOSURE_SALT_DOMAIN`]), so the holder can
//! open any field later without storing salts. A [`DisclosureProof`] then
//! carries the revealed values and, in `proofs`, their salts
//! (`sdo1:<hex>`); [`SelectiveDisclosure::verify_disclosure`] recomputes
//! each commitment and needs no key.
//!
//! * **Hiding**: without the key the salts are unpredictable, so a
//!   commitment does not reveal a low-entropy value (a yes/no flag, a
//!   statute id from a short list) to someone who tries candidates - as
//!   long as the key stays secret. Everyone who knows the key can open
//!   every field.
//! * **Binding**: rests on the collision resistance of SHA-256; a revealed
//!   value cannot be swapped for another, moved to another field or to
//!   another record.
//! * **Not authenticated**: the [`CommittedRecord`] is whatever the
//!   verifier received; it shows what the holder committed to, not that the
//!   holder is entitled to speak for the record. For an issuer-signed
//!   record use the second way.
//! * Commitments of the same record are deterministic (equal salts), so
//!   two commitments of one record are linkable.
//!
//! # Signed records ([`SelectiveDisclosure::sign_record`])
//!
//! The record's fields are committed with random salts and an RFC 6962
//! Merkle root over them is signed by the issuer's `legalis_crypto::sign`
//! key (hybrid Ed25519 + ML-DSA-65 by default), through
//! `legalis_crypto::commit` under the record context
//! [`SELECTIVE_DISCLOSURE_CONTEXT`]. A disclosure always reveals the record
//! id and is checked against keys the verifier trusts
//! ([`SelectiveDisclosure::verify_signed_disclosure`]). See the security
//! model of `legalis_crypto::commit` (linkable, reveals the number of
//! fields).
//!
//! # Statistics and summaries
//!
//! [`StatisticDisclosure::commitment`] and [`AuditSummary::commitment`] are
//! authentication tags (`hmac-sha256:<hex>`, HMAC-SHA-256 under the
//! commitment key) over the disclosed value and the RFC 6962 root of the
//! records it was computed from. They are not hiding (the value is
//! disclosed next to them); only a holder of the key can check them, with
//! [`SelectiveDisclosure::verify_statistic`] and
//! [`SelectiveDisclosure::verify_summary`], against the same records.
//!
//! Commitments and proofs written by 0.1.6 (16 hex digits, an unsalted
//! 64-bit hash) never verify.

use crate::contexts::{
    SELECTIVE_DISCLOSURE_CONTEXT, SELECTIVE_DISCLOSURE_FIELD_DOMAIN,
    SELECTIVE_DISCLOSURE_RECORDS_DOMAIN, SELECTIVE_DISCLOSURE_SALT_DOMAIN,
    SELECTIVE_DISCLOSURE_STATISTIC_DOMAIN,
};
use crate::integrity::record_set;
use crate::{AuditError, AuditRecord, AuditResult};
use legalis_crypto::canonical::canonical_digest;
use legalis_crypto::commit::{Disclosure, RecordBuilder, SignedRecord};
use legalis_crypto::encoding::{hex_decode, hex_encode};
use legalis_crypto::hash::Digest;
use legalis_crypto::mac::{hmac_sha256, verify_hmac_sha256};
use legalis_crypto::secret::SecretBytes;
use legalis_crypto::sign::{PublicKeyId, Signer, TrustStore};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::SystemTime;
use uuid::Uuid;

/// The shortest commitment key accepted, in bytes.
pub const MIN_COMMITMENT_KEY_LEN: usize = 32;

/// The prefix of a field commitment in [`CommittedRecord::commitments`].
pub const COMMITMENT_PREFIX: &str = "sdc1:";

/// The prefix of a field opening (its salt) in [`DisclosureProof::proofs`].
pub const OPENING_PREFIX: &str = "sdo1:";

/// The prefix of the tag of a statistic or summary disclosure.
pub const TAG_PREFIX: &str = "hmac-sha256:";

/// The record fields that can be committed and disclosed.
pub const FIELD_NAMES: [&str; 7] = [
    "id",
    "timestamp",
    "statute_id",
    "subject_id",
    "event_type",
    "actor",
    "record_hash",
];

/// Selective disclosure manager
pub struct SelectiveDisclosure {
    commitment_key: SecretBytes,
}

impl std::fmt::Debug for SelectiveDisclosure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectiveDisclosure")
            .field("commitment_key", &"[redacted]")
            .finish()
    }
}

#[derive(Serialize)]
struct SaltInput<'a> {
    record_id: &'a Uuid,
    field: &'a str,
}

#[derive(Serialize)]
struct FieldView<'a> {
    record_id: &'a Uuid,
    field: &'a str,
    salt: &'a str,
    value: &'a str,
}

#[derive(Serialize)]
struct StatisticStatement<'a> {
    kind: &'a str,
    statistic: Option<StatisticType>,
    value: Option<f64>,
    total_records: usize,
    field_summaries: Option<BTreeMap<&'a str, (usize, usize, bool)>>,
    records_root: Option<String>,
}

fn bad_key() -> AuditError {
    AuditError::InvalidRecord(format!(
        "the selective-disclosure commitment key must be at least {MIN_COMMITMENT_KEY_LEN} bytes"
    ))
}

impl SelectiveDisclosure {
    /// Create a new selective disclosure manager. `commitment_key` is the
    /// secret from which the salts are derived; a key shorter than
    /// [`MIN_COMMITMENT_KEY_LEN`] bytes makes every operation that needs it
    /// fail (see [`SelectiveDisclosure::try_new`]).
    pub fn new(commitment_key: Vec<u8>) -> Self {
        Self {
            commitment_key: SecretBytes::from_slice(&commitment_key),
        }
    }

    /// [`SelectiveDisclosure::new`] that refuses a short key.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a key shorter than
    /// [`MIN_COMMITMENT_KEY_LEN`] bytes.
    pub fn try_new(commitment_key: &[u8]) -> AuditResult<Self> {
        if commitment_key.len() < MIN_COMMITMENT_KEY_LEN {
            return Err(bad_key());
        }
        Ok(Self {
            commitment_key: SecretBytes::from_slice(commitment_key),
        })
    }

    /// A manager with a fresh random 32-byte key.
    ///
    /// # Errors
    ///
    /// The randomness errors of legalis-crypto.
    pub fn generate() -> AuditResult<Self> {
        let key = legalis_crypto::rand::random_bytes(MIN_COMMITMENT_KEY_LEN)?;
        Self::try_new(&key)
    }

    fn key(&self) -> AuditResult<&[u8]> {
        let key = self.commitment_key.expose();
        if key.len() < MIN_COMMITMENT_KEY_LEN {
            return Err(bad_key());
        }
        Ok(key)
    }

    fn salt(&self, record_id: &Uuid, field: &str) -> AuditResult<Digest<32>> {
        let input = canonical_digest(
            SELECTIVE_DISCLOSURE_SALT_DOMAIN,
            &SaltInput { record_id, field },
        )?;
        Ok(hmac_sha256(self.key()?, input.as_bytes())?)
    }

    /// Create committed audit record with all fields hidden. When the key
    /// is too short the result has no commitments and nothing verifies
    /// against it; [`SelectiveDisclosure::try_commit_record`] reports the
    /// reason.
    pub fn commit_record(&self, record: &AuditRecord) -> CommittedRecord {
        self.try_commit_record(record).unwrap_or_else(|e| {
            tracing::warn!(record = %record.id, "selective disclosure: no commitments: {e}");
            CommittedRecord {
                record_id: record.id,
                commitments: HashMap::new(),
                disclosed_fields: HashSet::new(),
            }
        })
    }

    /// Commits to every field of `record` (see the module documentation).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a short key or a field that cannot
    /// be encoded.
    pub fn try_commit_record(&self, record: &AuditRecord) -> AuditResult<CommittedRecord> {
        let mut commitments = HashMap::new();
        for (name, value) in extract_fields(record) {
            let salt = self.salt(&record.id, name)?;
            let commitment = field_commitment(&record.id, name, &salt, &value)?;
            commitments.insert(name.to_string(), commitment);
        }
        Ok(CommittedRecord {
            record_id: record.id,
            commitments,
            disclosed_fields: HashSet::new(),
        })
    }

    /// Selectively disclose specific fields: the values and their salts.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when `committed` is for another
    /// record, for an unknown field name, or a short key.
    pub fn disclose_fields(
        &self,
        record: &AuditRecord,
        committed: &mut CommittedRecord,
        field_names: &[&str],
    ) -> AuditResult<DisclosureProof> {
        if committed.record_id != record.id {
            return Err(AuditError::InvalidRecord(
                "the committed record is for another audit record".into(),
            ));
        }
        let fields: HashMap<&str, String> = extract_fields(record).into_iter().collect();
        let mut revealed_fields = HashMap::new();
        let mut proofs = HashMap::new();
        for field_name in field_names {
            let value = fields.get(field_name).ok_or_else(|| {
                AuditError::InvalidRecord(format!("unknown record field {field_name:?}"))
            })?;
            let salt = self.salt(&record.id, field_name)?;
            revealed_fields.insert(field_name.to_string(), value.clone());
            proofs.insert(
                field_name.to_string(),
                format!("{OPENING_PREFIX}{}", salt.to_hex()),
            );
        }
        for field_name in field_names {
            committed.disclosed_fields.insert(field_name.to_string());
        }
        Ok(DisclosureProof {
            record_id: record.id,
            revealed_fields,
            proofs,
        })
    }

    /// Verify a disclosure proof: it is for the committed record, it
    /// reveals at least one field, every revealed field has exactly one
    /// opening, and each value with its salt recomputes the commitment.
    /// Needs no key. Malformed or 0.1.6 proofs give `Ok(false)`.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when a commitment cannot be recomputed
    /// (an encoding failure).
    pub fn verify_disclosure(
        &self,
        committed: &CommittedRecord,
        proof: &DisclosureProof,
    ) -> AuditResult<bool> {
        if committed.record_id != proof.record_id || proof.revealed_fields.is_empty() {
            return Ok(false);
        }
        if proof.proofs.len() != proof.revealed_fields.len() {
            return Ok(false);
        }
        for (field_name, field_value) in &proof.revealed_fields {
            let (Some(expected), Some(opening)) = (
                committed.commitments.get(field_name),
                proof.proofs.get(field_name),
            ) else {
                return Ok(false);
            };
            let Some(salt) = parse_opening(opening) else {
                return Ok(false);
            };
            let computed = field_commitment(&proof.record_id, field_name, &salt, field_value)?;
            if &computed != expected {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Create a redacted record with only disclosed fields visible.
    /// `redacted_field_count` is the number of [`FIELD_NAMES`] not
    /// disclosed.
    pub fn create_redacted_record(&self, proof: &DisclosureProof) -> RedactedRecord {
        let disclosed = proof
            .revealed_fields
            .keys()
            .filter(|k| FIELD_NAMES.contains(&k.as_str()))
            .count();
        RedactedRecord {
            record_id: proof.record_id,
            disclosed_fields: proof.revealed_fields.clone(),
            redacted_field_count: FIELD_NAMES.len().saturating_sub(disclosed),
        }
    }

    /// Selectively disclose statistics without revealing individual
    /// records. The commitment is the tag described in the module
    /// documentation.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a short key;
    /// [`AuditError::TamperDetected`] when a record's hash does not verify.
    pub fn disclose_statistics(
        &self,
        records: &[AuditRecord],
        statistic: StatisticType,
    ) -> AuditResult<StatisticDisclosure> {
        let value = statistic_value(records, statistic);
        let commitment = self.tag(&StatisticStatement {
            kind: "statistic",
            statistic: Some(statistic),
            value: Some(value),
            total_records: records.len(),
            field_summaries: None,
            records_root: records_root(records)?,
        })?;
        Ok(StatisticDisclosure {
            statistic_type: statistic,
            value,
            commitment,
        })
    }

    /// Checks a statistic disclosure against `records`: the value is the
    /// statistic of these records and the tag was made with this key over
    /// them.
    ///
    /// # Errors
    ///
    /// As [`SelectiveDisclosure::disclose_statistics`].
    pub fn verify_statistic(
        &self,
        disclosure: &StatisticDisclosure,
        records: &[AuditRecord],
    ) -> AuditResult<bool> {
        let value = statistic_value(records, disclosure.statistic_type);
        if value.to_bits() != disclosure.value.to_bits() {
            return Ok(false);
        }
        self.check_tag(
            &StatisticStatement {
                kind: "statistic",
                statistic: Some(disclosure.statistic_type),
                value: Some(value),
                total_records: records.len(),
                field_summaries: None,
                records_root: records_root(records)?,
            },
            &disclosure.commitment,
        )
    }

    /// Create a privacy-preserving summary with selective disclosure. When
    /// the summary cannot be tagged (a short key, a record whose hash does
    /// not verify) its `commitment` is empty and never verifies;
    /// [`SelectiveDisclosure::try_create_summary`] reports the reason.
    pub fn create_summary(
        &self,
        records: &[AuditRecord],
        disclose_fields: &[&str],
    ) -> AuditSummary {
        self.try_create_summary(records, disclose_fields)
            .unwrap_or_else(|e| {
                tracing::warn!("selective disclosure: summary not tagged: {e}");
                AuditSummary {
                    total_records: records.len(),
                    field_summaries: field_summaries(records, disclose_fields),
                    commitment: String::new(),
                }
            })
    }

    /// [`SelectiveDisclosure::create_summary`] with errors.
    ///
    /// # Errors
    ///
    /// As [`SelectiveDisclosure::disclose_statistics`].
    pub fn try_create_summary(
        &self,
        records: &[AuditRecord],
        disclose_fields: &[&str],
    ) -> AuditResult<AuditSummary> {
        let summaries = field_summaries(records, disclose_fields);
        let commitment = self.tag(&summary_statement(records, &summaries)?)?;
        Ok(AuditSummary {
            total_records: records.len(),
            field_summaries: summaries,
            commitment,
        })
    }

    /// Checks a summary against `records`: the counts are those of these
    /// records and the tag was made with this key over them.
    ///
    /// # Errors
    ///
    /// As [`SelectiveDisclosure::disclose_statistics`].
    pub fn verify_summary(
        &self,
        summary: &AuditSummary,
        records: &[AuditRecord],
    ) -> AuditResult<bool> {
        let names: Vec<&str> = summary.field_summaries.keys().map(String::as_str).collect();
        let summaries = field_summaries(records, &names);
        let same = summary.total_records == records.len()
            && summaries.iter().all(|(k, v)| {
                summary.field_summaries.get(k).is_some_and(|s| {
                    s.unique_count == v.unique_count
                        && s.total_count == v.total_count
                        && s.sample_disclosed == v.sample_disclosed
                })
            });
        if !same {
            return Ok(false);
        }
        self.check_tag(
            &summary_statement(records, &summary.field_summaries)?,
            &summary.commitment,
        )
    }

    fn tag(&self, statement: &StatisticStatement<'_>) -> AuditResult<String> {
        let digest = canonical_digest(SELECTIVE_DISCLOSURE_STATISTIC_DOMAIN, statement)?;
        let tag = hmac_sha256(self.key()?, digest.as_bytes())?;
        Ok(format!("{TAG_PREFIX}{}", tag.to_hex()))
    }

    fn check_tag(&self, statement: &StatisticStatement<'_>, tag: &str) -> AuditResult<bool> {
        let Some(bytes) = tag
            .strip_prefix(TAG_PREFIX)
            .filter(|h| h.len() == 64)
            .and_then(|h| hex_decode(h).ok())
        else {
            return Ok(false);
        };
        let digest = canonical_digest(SELECTIVE_DISCLOSURE_STATISTIC_DOMAIN, statement)?;
        Ok(verify_hmac_sha256(self.key()?, digest.as_bytes(), &bytes).is_ok())
    }

    /// Commits to the fields of `record` with random salts and signs the
    /// Merkle root with `signer` (see the module documentation). Keep the
    /// result secret: it can open every field.
    ///
    /// # Errors
    ///
    /// The record hash errors of [`AuditRecord::try_verify`]; the errors of
    /// `legalis_crypto::commit` and of the signer.
    pub fn sign_record(record: &AuditRecord, signer: &dyn Signer) -> AuditResult<SignedRecord> {
        record.try_verify()?;
        let mut builder = RecordBuilder::new(SELECTIVE_DISCLOSURE_CONTEXT)?;
        for (name, value) in extract_fields(record) {
            builder = builder.field(name, value.as_bytes())?;
        }
        Ok(builder.build()?.sign(signer)?)
    }

    /// Discloses the record id and the fields `names` of a signed record.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an unknown field name; the errors
    /// of `legalis_crypto::commit`.
    pub fn disclose_signed(signed: &SignedRecord, names: &[&str]) -> AuditResult<Disclosure> {
        let mut all: Vec<&str> = vec!["id"];
        for name in names {
            if !FIELD_NAMES.contains(name) {
                return Err(AuditError::InvalidRecord(format!(
                    "unknown record field {name:?}"
                )));
            }
            if !all.contains(name) {
                all.push(name);
            }
        }
        Ok(signed.disclose(&all)?)
    }

    /// Verifies a disclosure of a signed record against the issuer keys in
    /// `trust` at time `at` and returns the record id, the issuer and the
    /// revealed fields.
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] for a disclosure that does not
    /// verify (another context, a changed, renamed or moved field, a bad
    /// signature); the trust store's errors; [`AuditError::InvalidRecord`]
    /// when the record id is not disclosed or a value is not text.
    pub fn verify_signed_disclosure(
        disclosure: &Disclosure,
        trust: &TrustStore,
        at: SystemTime,
    ) -> AuditResult<VerifiedRecordDisclosure> {
        let verified = disclosure.verify(trust, at, SELECTIVE_DISCLOSURE_CONTEXT)?;
        let mut fields = HashMap::new();
        for (_, name, value) in verified.fields() {
            let text = String::from_utf8(value.to_vec()).map_err(|_| {
                AuditError::InvalidRecord(format!("disclosed field {name:?} is not text"))
            })?;
            fields.insert(name.to_string(), text);
        }
        let record_id = fields
            .get("id")
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| {
                AuditError::InvalidRecord("the disclosure does not reveal the record id".into())
            })?;
        Ok(VerifiedRecordDisclosure {
            record_id,
            issuer: verified.issuer(),
            field_count: verified.field_count(),
            fields,
        })
    }
}

/// A verified disclosure of a signed record
/// ([`SelectiveDisclosure::verify_signed_disclosure`]).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VerifiedRecordDisclosure {
    /// The record id (always disclosed).
    pub record_id: Uuid,
    /// The key that signed the record, trusted at the validation time.
    pub issuer: PublicKeyId,
    /// The number of fields the record has.
    pub field_count: u32,
    /// The revealed fields, the record id included.
    pub fields: HashMap<String, String>,
}

fn extract_fields(record: &AuditRecord) -> Vec<(&'static str, String)> {
    vec![
        ("id", record.id.to_string()),
        ("timestamp", record.timestamp.to_rfc3339()),
        ("statute_id", record.statute_id.clone()),
        ("subject_id", record.subject_id.to_string()),
        ("event_type", format!("{:?}", record.event_type)),
        ("actor", format!("{:?}", record.actor)),
        ("record_hash", record.record_hash.clone()),
    ]
}

fn field_commitment(
    record_id: &Uuid,
    field: &str,
    salt: &Digest<32>,
    value: &str,
) -> AuditResult<String> {
    let salt = salt.to_hex();
    let digest = canonical_digest(
        SELECTIVE_DISCLOSURE_FIELD_DOMAIN,
        &FieldView {
            record_id,
            field,
            salt: &salt,
            value,
        },
    )?;
    Ok(format!("{COMMITMENT_PREFIX}{}", digest.to_hex()))
}

fn parse_opening(text: &str) -> Option<Digest<32>> {
    let hex = text.strip_prefix(OPENING_PREFIX)?;
    let digest = Digest::<32>::from_hex(hex).ok()?;
    (digest.to_hex() == hex).then_some(digest)
}

fn records_root(records: &[AuditRecord]) -> AuditResult<Option<String>> {
    if records.is_empty() {
        return Ok(None);
    }
    let root = record_set::records_root(SELECTIVE_DISCLOSURE_RECORDS_DOMAIN, records)?;
    Ok(Some(hex_encode(&root)))
}

fn statistic_value(records: &[AuditRecord], statistic: StatisticType) -> f64 {
    let count = |n: usize| n as f64;
    match statistic {
        StatisticType::Count => count(records.len()),
        StatisticType::UniqueStatutes => count(
            records
                .iter()
                .map(|r| &r.statute_id)
                .collect::<HashSet<_>>()
                .len(),
        ),
        StatisticType::UniqueSubjects => count(
            records
                .iter()
                .map(|r| r.subject_id)
                .collect::<HashSet<_>>()
                .len(),
        ),
        StatisticType::TimeSpan => {
            let times = records.iter().map(|r| r.timestamp.timestamp());
            match (times.clone().min(), times.max()) {
                (Some(first), Some(last)) => (last - first) as f64,
                _ => 0.0,
            }
        }
    }
}

fn field_summaries(records: &[AuditRecord], names: &[&str]) -> HashMap<String, FieldSummary> {
    let mut summaries = HashMap::new();
    for name in names {
        let values: Vec<String> = records
            .iter()
            .filter_map(|r| {
                extract_fields(r)
                    .into_iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, v)| v)
            })
            .collect();
        let unique: HashSet<&String> = values.iter().collect();
        summaries.insert(
            name.to_string(),
            FieldSummary {
                unique_count: unique.len(),
                total_count: values.len(),
                sample_disclosed: false,
            },
        );
    }
    summaries
}

fn summary_statement<'a>(
    records: &[AuditRecord],
    summaries: &'a HashMap<String, FieldSummary>,
) -> AuditResult<StatisticStatement<'a>> {
    Ok(StatisticStatement {
        kind: "summary",
        statistic: None,
        value: None,
        total_records: records.len(),
        field_summaries: Some(
            summaries
                .iter()
                .map(|(k, v)| {
                    (
                        k.as_str(),
                        (v.unique_count, v.total_count, v.sample_disclosed),
                    )
                })
                .collect(),
        ),
        records_root: records_root(records)?,
    })
}

/// Committed audit record with hidden fields
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommittedRecord {
    pub record_id: Uuid,
    /// Field name to commitment (`sdc1:<hex>`)
    pub commitments: HashMap<String, String>,
    pub disclosed_fields: HashSet<String>,
}

/// Disclosure proof for revealing specific fields
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisclosureProof {
    pub record_id: Uuid,
    pub revealed_fields: HashMap<String, String>,
    /// Field name to opening (its salt, `sdo1:<hex>`)
    pub proofs: HashMap<String, String>,
}

/// Redacted record with only disclosed fields
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedactedRecord {
    pub record_id: Uuid,
    pub disclosed_fields: HashMap<String, String>,
    pub redacted_field_count: usize,
}

/// Types of statistics that can be disclosed
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum StatisticType {
    Count,
    UniqueStatutes,
    UniqueSubjects,
    TimeSpan,
}

/// Statistic disclosure with commitment
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatisticDisclosure {
    pub statistic_type: StatisticType,
    pub value: f64,
    /// Authentication tag (`hmac-sha256:<hex>`) over the value and the records
    pub commitment: String,
}

/// Summary with selective disclosure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditSummary {
    pub total_records: usize,
    pub field_summaries: HashMap<String, FieldSummary>,
    /// Authentication tag (`hmac-sha256:<hex>`) over the summary and the records
    pub commitment: String,
}

/// Summary for a specific field
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldSummary {
    pub unique_count: usize,
    pub total_count: usize,
    pub sample_disclosed: bool,
}

#[cfg(test)]
#[path = "selective_disclosure_tests.rs"]
mod tests;

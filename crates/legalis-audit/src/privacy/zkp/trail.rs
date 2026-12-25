//! Integrity and existence proofs: a signed trail statement over a Merkle
//! tree of blinded record leaves.
//!
//! * salt of a record = HMAC-SHA256(k, record id bytes), with
//!   k = HKDF-SHA256(ikm = the operator's encoded signing key,
//!   info = [`ZK_RECORD_SALT_KEY_INFO`]) (RFC 5869, RFC 2104);
//! * blinded commitment = canonical digest under
//!   [`ZK_RECORD_BLINDING_DOMAIN`] of `{salt, record_hash}`;
//! * leaf = RFC 6962 leaf hash of the canonical digest under
//!   [`ZK_RECORD_LEAF_DOMAIN`] of `{record_id, timestamp, commitment}`;
//! * trail root = RFC 6962 Merkle tree head over the leaves in order;
//! * trail statement = canonical digest under [`ZK_TRAIL_STATEMENT_DOMAIN`]
//!   of `{record_count, first_timestamp, last_timestamp, trail_root}`,
//!   signed under [`ZK_TRAIL_SIGNATURE_CONTEXT`].

use super::{ProofType, ZkProof, param, params_are, params_with_format};
use crate::contexts::{
    ZK_RECORD_BLINDING_DOMAIN, ZK_RECORD_LEAF_DOMAIN, ZK_RECORD_SALT_KEY_INFO,
    ZK_TRAIL_SIGNATURE_CONTEXT, ZK_TRAIL_STATEMENT_DOMAIN,
};
use crate::{AuditError, AuditRecord, AuditResult};
use legalis_crypto::canonical::canonical_digest;
use legalis_crypto::encoding::hex_encode;
use legalis_crypto::hash::Digest;
use legalis_crypto::kdf::hkdf_sha256;
use legalis_crypto::mac::hmac_sha256;
use legalis_crypto::merkle::{self, InclusionProof, MerkleTree};
use legalis_crypto::secret::SecretBytes;
use legalis_crypto::sign::{PublicKey, Signature, SigningKey};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

/// The most records one trail proof covers.
pub const MAX_TRAIL_RECORDS: usize = 1 << 20;

/// The longest inclusion path a proof may carry (a tree of 2^64 leaves).
const MAX_PATH_LEN: usize = 64;

/// The salt that opens one record's blinded commitment in a trail proof
/// ([`super::ZkProofGenerator::record_opening`]). It reveals nothing about
/// other records; hand it over only together with the record it opens.
#[derive(Clone, PartialEq, Eq)]
pub struct RecordOpening {
    salt: [u8; 32],
}

impl RecordOpening {
    /// Lowercase hex of the salt, for transport.
    #[must_use]
    pub fn to_hex(&self) -> String {
        hex_encode(&self.salt)
    }

    /// Parses the hex form written by [`RecordOpening::to_hex`].
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for anything but 64 lowercase hex
    /// digits.
    pub fn from_hex(text: &str) -> AuditResult<Self> {
        parse_hex32(text)
            .map(|salt| Self { salt })
            .ok_or_else(|| AuditError::InvalidRecord("record opening: not 64 hex digits".into()))
    }
}

impl fmt::Debug for RecordOpening {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecordOpening(..)")
    }
}

/// 64 lowercase hex digits, strictly.
fn parse_hex32(text: &str) -> Option<[u8; 32]> {
    let digest = Digest::<32>::from_hex(text).ok()?;
    (digest.to_hex() == text).then(|| digest.into_bytes())
}

fn salt_key(key: &SigningKey) -> AuditResult<SecretBytes> {
    let secret = key.export_secret();
    Ok(hkdf_sha256(
        b"",
        secret.expose(),
        ZK_RECORD_SALT_KEY_INFO.as_bytes(),
        32,
    )?)
}

fn record_salt(salt_key: &SecretBytes, record_id: &Uuid) -> AuditResult<[u8; 32]> {
    Ok(hmac_sha256(salt_key.expose(), record_id.as_bytes())?.into_bytes())
}

#[derive(Serialize)]
struct BlindView<'a> {
    salt: String,
    record_hash: &'a str,
}

fn blinded_commitment(salt: &[u8; 32], record_hash: &str) -> AuditResult<String> {
    let view = BlindView {
        salt: hex_encode(salt),
        record_hash,
    };
    Ok(canonical_digest(ZK_RECORD_BLINDING_DOMAIN, &view)?.to_hex())
}

#[derive(Serialize)]
struct LeafView<'a> {
    record_id: &'a str,
    timestamp: &'a str,
    commitment: &'a str,
}

fn leaf(record_id: &str, timestamp: &str, commitment: &str) -> AuditResult<Digest<32>> {
    let view = LeafView {
        record_id,
        timestamp,
        commitment,
    };
    let digest = canonical_digest(ZK_RECORD_LEAF_DOMAIN, &view)?;
    Ok(merkle::leaf_hash(digest.as_bytes()))
}

/// The four signed parameters of a trail.
#[derive(Serialize)]
struct TrailStatement<'a> {
    record_count: &'a str,
    first_timestamp: &'a str,
    last_timestamp: &'a str,
    trail_root: &'a str,
}

const TRAIL_KEYS: [&str; 4] = [
    "record_count",
    "first_timestamp",
    "last_timestamp",
    "trail_root",
];

fn statement_digest(params: &BTreeMap<String, String>) -> Option<Digest<32>> {
    let get = |k: &str| params.get(k).map(String::as_str);
    let statement = TrailStatement {
        record_count: get("record_count")?,
        first_timestamp: get("first_timestamp")?,
        last_timestamp: get("last_timestamp")?,
        trail_root: get("trail_root")?,
    };
    canonical_digest(ZK_TRAIL_STATEMENT_DOMAIN, &statement).ok()
}

struct Trail {
    tree: MerkleTree,
    commitments: Vec<String>,
    statement: BTreeMap<String, String>,
}

/// Checks that `records` is an intact chain segment: every record hash
/// verifies and every record after the first links to its predecessor.
fn check_segment(records: &[AuditRecord]) -> AuditResult<()> {
    for (position, record) in records.iter().enumerate() {
        crate::chain::verify_record(record)?;
        if position > 0
            && record.previous_hash.as_deref() != Some(&records[position - 1].record_hash)
        {
            return Err(AuditError::TamperDetected(format!(
                "record {} (position {position}) does not link to the record before it",
                record.id
            )));
        }
    }
    Ok(())
}

fn build(key: &SigningKey, records: &[AuditRecord]) -> AuditResult<Trail> {
    let (Some(first), Some(last)) = (records.first(), records.last()) else {
        return Err(AuditError::InvalidRecord(
            "a trail proof needs at least one record".into(),
        ));
    };
    if records.len() > MAX_TRAIL_RECORDS {
        return Err(AuditError::InvalidRecord(format!(
            "a trail proof covers at most {MAX_TRAIL_RECORDS} records"
        )));
    }
    check_segment(records)?;
    let salt_key = salt_key(key)?;
    let mut tree = MerkleTree::new();
    let mut commitments = Vec::with_capacity(records.len());
    for record in records {
        let commitment =
            blinded_commitment(&record_salt(&salt_key, &record.id)?, &record.record_hash)?;
        tree.push_leaf_hash(leaf(
            &record.id.to_string(),
            &record.timestamp.to_rfc3339(),
            &commitment,
        )?);
        commitments.push(commitment);
    }
    let mut statement = BTreeMap::new();
    statement.insert("record_count".into(), records.len().to_string());
    statement.insert("first_timestamp".into(), first.timestamp.to_rfc3339());
    statement.insert("last_timestamp".into(), last.timestamp.to_rfc3339());
    statement.insert("trail_root".into(), tree.root().to_hex());
    Ok(Trail {
        tree,
        commitments,
        statement,
    })
}

fn sign_statement(key: &SigningKey, statement: &BTreeMap<String, String>) -> AuditResult<String> {
    let digest = statement_digest(statement)
        .ok_or_else(|| AuditError::InvalidRecord("trail statement cannot be encoded".into()))?;
    Ok(key
        .sign(ZK_TRAIL_SIGNATURE_CONTEXT, digest.as_bytes())?
        .to_string())
}

pub(super) fn prove_integrity(key: &SigningKey, records: &[AuditRecord]) -> AuditResult<ZkProof> {
    let trail = build(key, records)?;
    let digest = statement_digest(&trail.statement)
        .ok_or_else(|| AuditError::InvalidRecord("trail statement cannot be encoded".into()))?;
    let response = sign_statement(key, &trail.statement)?;
    let mut params = params_with_format(&[]);
    params.extend(trail.statement.clone());
    Ok(ZkProof {
        proof_type: ProofType::IntegrityProof,
        commitment: trail.tree.root().to_hex(),
        challenge: digest.to_hex(),
        response,
        public_params: params.into_iter().collect(),
    })
}

pub(super) fn prove_existence(
    key: &SigningKey,
    records: &[AuditRecord],
    index: usize,
) -> AuditResult<ZkProof> {
    let Some(record) = records.get(index) else {
        return Err(AuditError::InvalidRecord(format!(
            "record index {index} is outside the trail of {} records",
            records.len()
        )));
    };
    let trail = build(key, records)?;
    let (leaf_index, size) = (index as u64, records.len() as u64);
    let path = trail.tree.inclusion_proof(leaf_index, size)?;
    let challenge = path
        .path()
        .iter()
        .map(Digest::to_hex)
        .collect::<Vec<_>>()
        .join(",");
    let response = sign_statement(key, &trail.statement)?;
    let mut params = params_with_format(&[
        ("record_id", record.id.to_string()),
        ("timestamp", record.timestamp.to_rfc3339()),
        ("leaf_index", index.to_string()),
    ]);
    params.extend(trail.statement);
    let commitment = trail.commitments.get(index).cloned().ok_or_else(|| {
        AuditError::InvalidRecord("trail commitment missing for the record".into())
    })?;
    Ok(ZkProof {
        proof_type: ProofType::RecordExistence,
        commitment,
        challenge,
        response,
        public_params: params.into_iter().collect(),
    })
}

pub(super) fn opening(key: &SigningKey, record: &AuditRecord) -> AuditResult<RecordOpening> {
    Ok(RecordOpening {
        salt: record_salt(&salt_key(key)?, &record.id)?,
    })
}

/// The four trail parameters of a proof, checked for their syntax:
/// a positive decimal count without leading zeros, RFC 3339 timestamps
/// exactly as chrono writes them, a 64-digit lowercase hex root.
fn trail_params(proof: &ZkProof) -> Option<(BTreeMap<String, String>, u64, [u8; 32])> {
    let mut map = BTreeMap::new();
    for k in TRAIL_KEYS {
        map.insert(k.to_string(), param(proof, k)?.to_string());
    }
    let count_text = map.get("record_count")?;
    let count = u64::from_str(count_text).ok()?;
    if count == 0 || count.to_string() != *count_text {
        return None;
    }
    for k in ["first_timestamp", "last_timestamp"] {
        let text = map.get(k)?;
        let parsed = chrono::DateTime::parse_from_rfc3339(text).ok()?;
        if parsed.with_timezone(&chrono::Utc).to_rfc3339() != *text {
            return None;
        }
    }
    let root = parse_hex32(map.get("trail_root")?)?;
    Some((map, count, root))
}

fn signature_verifies(key: &PublicKey, statement: &BTreeMap<String, String>, text: &str) -> bool {
    let Some(digest) = statement_digest(statement) else {
        return false;
    };
    let Ok(signature) = Signature::from_str(text) else {
        return false;
    };
    signature.to_string() == text
        && key
            .verify(ZK_TRAIL_SIGNATURE_CONTEXT, digest.as_bytes(), &signature)
            .is_ok()
}

pub(super) fn verify_integrity(key: &PublicKey, proof: &ZkProof) -> bool {
    let Some((statement, _, root)) = trail_params(proof) else {
        return false;
    };
    let Some(digest) = statement_digest(&statement) else {
        return false;
    };
    let mut expected = params_with_format(&[]);
    expected.extend(statement.clone());
    params_are(proof, &expected)
        && proof.commitment == hex_encode(&root)
        && proof.challenge == digest.to_hex()
        && signature_verifies(key, &statement, &proof.response)
}

pub(super) fn verify_existence(key: &PublicKey, proof: &ZkProof) -> bool {
    existence_checks(key, proof).unwrap_or(false)
}

fn existence_checks(key: &PublicKey, proof: &ZkProof) -> Option<bool> {
    let (statement, count, root) = trail_params(proof)?;
    let record_id = param(proof, "record_id")?;
    let uuid = Uuid::parse_str(record_id).ok()?;
    let timestamp = param(proof, "timestamp")?;
    let parsed = chrono::DateTime::parse_from_rfc3339(timestamp).ok()?;
    let index_text = param(proof, "leaf_index")?;
    let index = u64::from_str(index_text).ok()?;
    if uuid.to_string() != record_id
        || parsed.with_timezone(&chrono::Utc).to_rfc3339() != timestamp
        || index.to_string() != index_text
        || index >= count
    {
        return Some(false);
    }
    let mut expected = params_with_format(&[
        ("record_id", record_id.to_string()),
        ("timestamp", timestamp.to_string()),
        ("leaf_index", index_text.to_string()),
    ]);
    expected.extend(statement.clone());
    if !params_are(proof, &expected) {
        return Some(false);
    }
    parse_hex32(&proof.commitment)?;
    let path = if proof.challenge.is_empty() {
        Vec::new()
    } else {
        let parts: Vec<&str> = proof.challenge.split(',').collect();
        if parts.len() > MAX_PATH_LEN {
            return Some(false);
        }
        parts
            .into_iter()
            .map(|p| parse_hex32(p).map(Digest::from_bytes))
            .collect::<Option<Vec<_>>>()?
    };
    let leaf = leaf(record_id, timestamp, &proof.commitment).ok()?;
    let inclusion = InclusionProof::new(index, count, path);
    Some(
        inclusion.verify(&leaf, &Digest::from_bytes(root)).is_ok()
            && signature_verifies(key, &statement, &proof.response),
    )
}

pub(super) fn opening_matches(
    proof: &ZkProof,
    record: &AuditRecord,
    opening: &RecordOpening,
) -> bool {
    crate::chain::verify_record(record).is_ok()
        && param(proof, "record_id") == Some(record.id.to_string().as_str())
        && param(proof, "timestamp") == Some(record.timestamp.to_rfc3339().as_str())
        && blinded_commitment(&opening.salt, &record.record_hash)
            .is_ok_and(|c| c == proof.commitment)
}

/// Entry points of the test vectors (independently computed values).
#[cfg(test)]
pub(super) mod tests_api {
    use super::*;

    pub(crate) fn blinded(salt: &[u8; 32], record_hash: &str) -> String {
        blinded_commitment(salt, record_hash).expect("commitment")
    }

    pub(crate) fn leaf_hex(record_id: &str, timestamp: &str, commitment: &str) -> String {
        leaf(record_id, timestamp, commitment)
            .expect("leaf")
            .to_hex()
    }

    pub(crate) fn root_hex(leaves: &[String]) -> String {
        MerkleTree::from_leaf_hashes(
            leaves
                .iter()
                .map(|l| Digest::<32>::from_hex(l).expect("hex")),
        )
        .root()
        .to_hex()
    }

    pub(crate) fn statement_hex(count: &str, first: &str, last: &str, root: &str) -> String {
        let mut map = BTreeMap::new();
        map.insert("record_count".to_string(), count.to_string());
        map.insert("first_timestamp".to_string(), first.to_string());
        map.insert("last_timestamp".to_string(), last.to_string());
        map.insert("trail_root".to_string(), root.to_string());
        statement_digest(&map).expect("digest").to_hex()
    }
}

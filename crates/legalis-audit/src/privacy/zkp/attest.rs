//! Count-range, membership and compliance proofs: `legalis_crypto::zk`
//! presentations of credentials the operator issues over committed values.
//!
//! The operator commits to the hidden values (Pedersen commitments in
//! ristretto255), signs the commitments as a credential and proves the
//! statement about them in zero knowledge (sigma protocols, Bulletproofs).
//! The statement's context is [`ZK_PROOF_PURPOSE`] with a subject that
//! names the proof type and binds the public parameters, so a presentation
//! made for one proof never verifies as another.

use super::{ProofType, ZkProof, ZkProofGenerator, param, params_are, params_with_format};
use crate::contexts::{ZK_PROOF_PURPOSE, ZK_SET_DIGEST_DOMAIN};
use crate::{AuditError, AuditRecord, AuditResult, DecisionResult, EventType};
use legalis_crypto::canonical::canonical_digest;
use legalis_crypto::encoding::{base64url_decode, base64url_encode};
use legalis_crypto::hash::sha256;
use legalis_crypto::sign::TrustStore;
use legalis_crypto::zk::{
    Credential, CredentialHeader, CredentialId, MAX_CONTEXT_SUBJECT_LEN, MAX_SET_SIZE, Predicate,
    Presentation, ProofContext, Statement, Witness,
};
use std::collections::BTreeMap;
use std::str::FromStr;
use std::time::SystemTime;
use uuid::Uuid;

/// The most records one compliance proof counts.
pub const MAX_COMPLIANCE_RECORDS: usize = 1 << 20;

/// The attributes a compliance predicate may name. Each is the number of
/// records with the stated property, as computed by [`compliance_counts`]:
///
/// | Attribute | Records counted |
/// |---|---|
/// | `total` | all |
/// | `automatic_decisions` | event type `AutomaticDecision` |
/// | `discretionary_reviews` | event type `DiscretionaryReview` |
/// | `human_overrides` | event type `HumanOverride` |
/// | `appeals` | event type `Appeal` |
/// | `statute_modifications` | event type `StatuteModified` |
/// | `simulation_runs` | event type `SimulationRun` |
/// | `deterministic_results` | result `Deterministic` |
/// | `discretion_results` | result `RequiresDiscretion` |
/// | `void_results` | result `Void` |
/// | `overridden_results` | result `Overridden` |
///
/// The predicate may compare an attribute with a constant
/// (`Predicate::at_most("human_overrides", 10u64)`) or two attributes
/// (`Predicate::compare_attributes`), as `legalis_crypto::zk` supports.
pub const COMPLIANCE_ATTRIBUTES: &[&str] = &[
    "total",
    "automatic_decisions",
    "discretionary_reviews",
    "human_overrides",
    "appeals",
    "statute_modifications",
    "simulation_runs",
    "deterministic_results",
    "discretion_results",
    "void_results",
    "overridden_results",
];

/// The counts of [`COMPLIANCE_ATTRIBUTES`] over `records`.
#[must_use]
pub fn compliance_counts(records: &[AuditRecord]) -> BTreeMap<&'static str, u64> {
    let mut counts: BTreeMap<&'static str, u64> =
        COMPLIANCE_ATTRIBUTES.iter().map(|a| (*a, 0u64)).collect();
    let mut bump = |name: &'static str| {
        if let Some(c) = counts.get_mut(name) {
            *c = c.saturating_add(1);
        }
    };
    for record in records {
        bump("total");
        bump(match record.event_type {
            EventType::AutomaticDecision => "automatic_decisions",
            EventType::DiscretionaryReview => "discretionary_reviews",
            EventType::HumanOverride => "human_overrides",
            EventType::Appeal => "appeals",
            EventType::StatuteModified => "statute_modifications",
            EventType::SimulationRun => "simulation_runs",
        });
        bump(match record.result {
            DecisionResult::Deterministic { .. } => "deterministic_results",
            DecisionResult::RequiresDiscretion { .. } => "discretion_results",
            DecisionResult::Void { .. } => "void_results",
            DecisionResult::Overridden { .. } => "overridden_results",
        });
    }
    counts
}

const COUNT_SUBJECT: &str = "count-range";
const MEMBERSHIP_SUBJECT: &str = "attribute-membership";

fn context(subject: &str) -> AuditResult<ProofContext> {
    Ok(ProofContext::new(ZK_PROOF_PURPOSE, subject)?)
}

fn not_satisfied(what: &str) -> impl Fn(legalis_crypto::CryptoError) -> AuditError + '_ {
    move |e| {
        if e.is_not_satisfied() {
            AuditError::InvalidRecord(format!("{what}: the statement does not hold"))
        } else {
            AuditError::from(e)
        }
    }
}

/// Issues a credential over `witness` and presents `statement` with it.
fn present(
    generator: &ZkProofGenerator,
    witness: Witness,
    statement: &Statement,
    what: &str,
) -> AuditResult<Presentation> {
    let key = generator.key()?;
    let now = SystemTime::from(generator.clock.now());
    let expires = now.checked_add(generator.validity).ok_or_else(|| {
        AuditError::InvalidRecord(format!("{what}: validity period out of range"))
    })?;
    let id = CredentialId::new(format!("legalis-audit-zkp:{}", Uuid::new_v4()))?;
    let header = CredentialHeader::new(id, now, expires)?;
    let credential = Credential::issue(key, header, witness)?;
    credential.present(statement).map_err(not_satisfied(what))
}

fn statement_digest(statement: &Statement) -> String {
    sha256(&statement.to_bytes()).to_hex()
}

/// The `commitment` field: the commitment of a single attribute, or the
/// SHA-256 of all committed attributes.
fn commitment_text(presentation: &Presentation, single: Option<&str>) -> Option<String> {
    let attributes = presentation.signed_commitments().attributes();
    match single {
        Some(name) => attributes.get(name).map(|(_, c)| c.to_string()),
        None => Some(sha256(&attributes.to_bytes()).to_hex()),
    }
}

fn proof_of(
    proof_type: ProofType,
    presentation: &Presentation,
    statement: &Statement,
    params: BTreeMap<String, String>,
    single: Option<&str>,
) -> AuditResult<ZkProof> {
    let commitment = commitment_text(presentation, single)
        .ok_or_else(|| AuditError::InvalidRecord("zk proof: commitment missing".into()))?;
    Ok(ZkProof {
        proof_type,
        commitment,
        challenge: statement_digest(statement),
        response: base64url_encode(&presentation.to_bytes()),
        public_params: params.into_iter().collect(),
    })
}

/// Checks a presentation-based proof against the statement the verifier
/// rebuilt, the parameters it expects and the pinned issuer.
fn check(
    trust: &TrustStore,
    at: SystemTime,
    proof: &ZkProof,
    statement: &Statement,
    expected: &BTreeMap<String, String>,
    single: Option<&str>,
) -> bool {
    if !params_are(proof, expected) || proof.challenge != statement_digest(statement) {
        return false;
    }
    let Ok(bytes) = base64url_decode(&proof.response) else {
        return false;
    };
    let Ok(presentation) = Presentation::from_bytes(&bytes) else {
        return false;
    };
    presentation.to_bytes() == bytes
        && presentation.verify(trust, at, statement).is_ok()
        && commitment_text(&presentation, single).as_deref() == Some(proof.commitment.as_str())
}

/// A decimal `u64` without sign or leading zeros.
fn parse_u64(text: &str) -> Option<u64> {
    let value = u64::from_str(text).ok()?;
    (value.to_string() == text).then_some(value)
}

fn to_u64(value: usize, what: &str) -> AuditResult<u64> {
    u64::try_from(value)
        .map_err(|_| AuditError::InvalidRecord(format!("{what} does not fit in 64 bits")))
}

pub(super) fn prove_count_range(
    generator: &ZkProofGenerator,
    actual: usize,
    min: usize,
    max: usize,
) -> AuditResult<ZkProof> {
    if actual < min || actual > max {
        return Err(AuditError::InvalidRecord(
            "Count not in specified range".to_string(),
        ));
    }
    let (actual, min, max) = (
        to_u64(actual, "count")?,
        to_u64(min, "minimum")?,
        to_u64(max, "maximum")?,
    );
    let statement = count_statement(min, max)?;
    let mut witness = Witness::new();
    witness.commit("count", actual)?;
    let presentation = present(generator, witness, &statement, "count-range proof")?;
    let params = params_with_format(&[
        ("min_count", min.to_string()),
        ("max_count", max.to_string()),
    ]);
    proof_of(
        ProofType::CountRangeProof,
        &presentation,
        &statement,
        params,
        Some("count"),
    )
}

fn count_statement(min: u64, max: u64) -> AuditResult<Statement> {
    Ok(Statement::new(
        Predicate::between("count", min, max),
        context(COUNT_SUBJECT)?,
    )?)
}

pub(super) fn verify_count_range(
    trust: &TrustStore,
    at: SystemTime,
    proof: &ZkProof,
    expected_range: Option<(u64, u64)>,
) -> bool {
    let (Some(min), Some(max)) = (
        param(proof, "min_count").and_then(parse_u64),
        param(proof, "max_count").and_then(parse_u64),
    ) else {
        return false;
    };
    if expected_range.is_some_and(|r| r != (min, max)) {
        return false;
    }
    let Ok(statement) = count_statement(min, max) else {
        return false;
    };
    let expected = params_with_format(&[
        ("min_count", min.to_string()),
        ("max_count", max.to_string()),
    ]);
    check(trust, at, proof, &statement, &expected, Some("count"))
}

/// Sorted, de-duplicated set values.
fn normalise_set(values: &[String]) -> Vec<String> {
    let mut set: Vec<String> = values.to_vec();
    set.sort();
    set.dedup();
    set
}

/// `(set_size, set_hash, set_values)` of a normalised set.
fn set_params(set: &[String]) -> AuditResult<Vec<(&'static str, String)>> {
    let hash = canonical_digest(ZK_SET_DIGEST_DOMAIN, set)?.to_hex();
    Ok(vec![
        ("set_size", set.len().to_string()),
        ("set_hash", hash),
        ("set_values", serde_json::to_string(set)?),
    ])
}

fn membership_statement(set: &[String]) -> AuditResult<Statement> {
    Ok(Statement::new(
        Predicate::is_in("value", set.iter().map(String::as_str)),
        context(MEMBERSHIP_SUBJECT)?,
    )?)
}

pub(super) fn prove_membership(
    generator: &ZkProofGenerator,
    value: &str,
    allowed: &[String],
) -> AuditResult<ZkProof> {
    let set = normalise_set(allowed);
    if set.is_empty() || set.len() > MAX_SET_SIZE {
        return Err(AuditError::InvalidRecord(format!(
            "a membership proof needs 1 to {MAX_SET_SIZE} distinct values"
        )));
    }
    if set.binary_search_by(|v| v.as_str().cmp(value)).is_err() {
        return Err(AuditError::InvalidRecord(
            "Attribute not in allowed set".to_string(),
        ));
    }
    let statement = membership_statement(&set)?;
    let mut witness = Witness::new();
    witness.commit("value", value)?;
    let presentation = present(generator, witness, &statement, "membership proof")?;
    let params = params_with_format(&set_params(&set)?);
    proof_of(
        ProofType::AttributeMembership,
        &presentation,
        &statement,
        params,
        Some("value"),
    )
}

pub(super) fn verify_membership(
    trust: &TrustStore,
    at: SystemTime,
    proof: &ZkProof,
    expected_set: Option<&[String]>,
) -> bool {
    let Some(text) = param(proof, "set_values") else {
        return false;
    };
    let Ok(set) = serde_json::from_str::<Vec<String>>(text) else {
        return false;
    };
    if set.is_empty() || set.len() > MAX_SET_SIZE || normalise_set(&set) != set {
        return false;
    }
    if expected_set.is_some_and(|e| normalise_set(e) != set) {
        return false;
    }
    let (Ok(pairs), Ok(statement)) = (set_params(&set), membership_statement(&set)) else {
        return false;
    };
    check(
        trust,
        at,
        proof,
        &statement,
        &params_with_format(&pairs),
        Some("value"),
    )
}

/// The statement of a compliance proof: the policy's predicate and the
/// public record count, for a subject that names both.
fn compliance_statement(
    policy_id: &str,
    records: u64,
    predicate: &Predicate,
) -> AuditResult<Statement> {
    let subject = format!("compliance/{records}/{policy_id}");
    if subject.len() > MAX_CONTEXT_SUBJECT_LEN {
        return Err(AuditError::InvalidRecord(format!(
            "compliance policy id longer than {} bytes",
            MAX_CONTEXT_SUBJECT_LEN.saturating_sub(32)
        )));
    }
    Ok(Statement::new(
        predicate.clone().and(Predicate::equals("total", records)),
        context(&subject)?,
    )?)
}

pub(super) fn prove_compliance(
    generator: &ZkProofGenerator,
    records: &[AuditRecord],
    policy_id: &str,
    predicate: Predicate,
) -> AuditResult<ZkProof> {
    if records.len() > MAX_COMPLIANCE_RECORDS {
        return Err(AuditError::InvalidRecord(format!(
            "a compliance proof counts at most {MAX_COMPLIANCE_RECORDS} records"
        )));
    }
    for record in records {
        crate::chain::verify_record(record)?;
    }
    let total = to_u64(records.len(), "record count")?;
    let statement = compliance_statement(policy_id, total, &predicate)?;
    let mut witness = Witness::new();
    for (name, count) in compliance_counts(records) {
        witness.commit(name, count)?;
    }
    let presentation = present(generator, witness, &statement, "compliance proof")?;
    let params = params_with_format(&[
        ("policy_id", policy_id.to_string()),
        ("verified_records", total.to_string()),
    ]);
    proof_of(
        ProofType::ComplianceProof,
        &presentation,
        &statement,
        params,
        None,
    )
}

pub(super) fn verify_compliance(
    trust: &TrustStore,
    at: SystemTime,
    proof: &ZkProof,
    policy_id: &str,
    predicate: &Predicate,
) -> bool {
    let Some(total) = param(proof, "verified_records").and_then(parse_u64) else {
        return false;
    };
    let Ok(statement) = compliance_statement(policy_id, total, predicate) else {
        return false;
    };
    let expected = params_with_format(&[
        ("policy_id", policy_id.to_string()),
        ("verified_records", total.to_string()),
    ]);
    check(trust, at, proof, &statement, &expected, None)
}

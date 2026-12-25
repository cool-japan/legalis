//! Regression tests for the hash and signature defects found by the review
//! of 0.1.7. Every test was run against the code before the fix and failed
//! there (those of functions added by the fix excepted).

use crate::autonomous::{
    ActionStatus, AttestationCheck, AttestationEngine, AttestationVerdict, CheckOutcome,
    ComplianceAttestation, ExecutionMode, RemediationAction, RemediationEngine, RemediationKind,
    RemediationRecord, verify_remediation_chain,
};
use crate::chain::tests::{legacy_chain, sample};
use crate::evidence::{EvidenceCollector, EvidenceItem, EvidencePackage, EvidenceType};
use crate::evidence::{ForensicImage, ImageFormat};
use crate::integrity::blockchain::{AnchorRegistry, BlockchainAnchor, BlockchainNetwork};
use crate::integrity::witness::{NotarizationPolicy, SimpleWitnessSigner, WitnessKeys};
use crate::quantum::{PqHashAlgorithm, QuantumIntegrityEngine};
use crate::{AuditError, AuditRecord, AuditTrail};
use chrono::{DateTime, Duration, TimeZone, Utc};
use legalis_crypto::sign::{SigningKey, Validity};
use std::time::SystemTime;
use uuid::Uuid;

fn chain(n: usize) -> Vec<AuditRecord> {
    let mut trail = AuditTrail::new();
    for i in 0..n {
        trail.record(sample(i)).expect("record");
    }
    trail
        .query(&crate::query::QueryBuilder::new())
        .expect("all")
}

fn at(second: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(1_800_000_000 + second, 0)
        .single()
        .expect("time")
}

fn signing_engine() -> AttestationEngine {
    AttestationEngine::with_defaults()
        .with_signing(3)
        .expect("key")
}

fn attest(engine: &mut AttestationEngine, n: usize) -> Vec<ComplianceAttestation> {
    (0..n)
        .map(|i| {
            engine
                .attest_records(&chain(3), at(i as i64), at(i as i64 + 1))
                .expect("attest")
        })
        .collect()
}

#[test]
fn every_field_of_an_attestation_is_hashed() {
    let mut attestation = attest(&mut signing_engine(), 1).remove(0);
    let verdict = attestation.verdict;
    assert!(attestation.verify_hash());
    attestation
        .checks
        .push(AttestationCheck::new("a", "b", CheckOutcome::Inconclusive));
    attestation.checks.pop();
    assert!(attestation.verify_hash());
    let nano = Duration::nanoseconds(1);
    type Edit<'a> = (&'a str, Box<dyn Fn(&mut ComplianceAttestation)>);
    let edits: Vec<Edit<'_>> = vec![
        ("id", Box::new(|a| a.id = Uuid::from_u128(1))),
        ("window_start", Box::new(move |a| a.window_start += nano)),
        ("window_end", Box::new(move |a| a.window_end += nano)),
        ("records_covered", Box::new(|a| a.records_covered += 1)),
        ("coverage_digest", Box::new(|a| a.coverage_digest.push('0'))),
        (
            "check id",
            Box::new(|a| {
                // Moving a character between fields.
                let c = a.checks[0].id.pop().expect("char");
                a.checks[0].description.insert(0, c);
            }),
        ),
        (
            "description",
            Box::new(|a| a.checks[0].description = "x".into()),
        ),
        (
            "outcome",
            Box::new(|a| a.checks[0].outcome = CheckOutcome::Inconclusive),
        ),
        (
            "detail",
            Box::new(|a| a.checks[0].detail = Some("x".into())),
        ),
        (
            "verdict",
            Box::new(move |a| {
                a.verdict = if verdict == AttestationVerdict::Compliant {
                    AttestationVerdict::NonCompliant
                } else {
                    AttestationVerdict::Compliant
                }
            }),
        ),
        (
            "algorithm",
            Box::new(|a| a.algorithm = PqHashAlgorithm::Sha512),
        ),
        ("generated_at", Box::new(move |a| a.generated_at += nano)),
        (
            "previous_hash",
            Box::new(|a| a.previous_hash = Some(String::new())),
        ),
    ];
    for (field, edit) in edits {
        let mut edited = attestation.clone();
        edit(&mut edited);
        assert!(!edited.verify_hash(), "{field}");
    }
}

#[test]
#[allow(deprecated)]
fn unsigned_and_foreign_attestations_are_not_accepted() {
    let mut engine = signing_engine();
    let chain = attest(&mut engine, 2);
    let mut stripped = chain.clone();
    for a in &mut stripped {
        a.signature = None;
    }
    let foreign = attest(&mut signing_engine(), 2);
    for bad in [stripped, foreign] {
        assert!(!bad[0].verify_signature().is_ok_and(|ok| ok));
        assert!(!crate::autonomous::verify_attestation_chain(&bad).is_ok_and(|ok| ok));
    }
}

#[test]
fn attested_coverage_is_recomputed() {
    let records = chain(3);
    let attestation = AttestationEngine::with_defaults()
        .attest_records(&records, at(0), at(1))
        .expect("attest");
    let mut reversed = records.clone();
    reversed.reverse();
    assert!(attestation.verify_coverage(&reversed));
    // Edited, but with the stored hash kept.
    let mut edited = records;
    edited[1].statute_id = "edited".into();
    assert!(!attestation.verify_coverage(&edited));
}

fn remediation_record() -> RemediationRecord {
    let mut record = RemediationEngine::new().dry_run(&[]);
    // An engine without rules plans nothing: take the record's hash after
    // adding an action, through a second record that repeats the engine.
    record.actions.push(RemediationAction {
        id: Uuid::from_u128(7),
        rule_id: "rule".into(),
        finding_id: Uuid::from_u128(8),
        invariant_id: "invariant".into(),
        kind: RemediationKind::IncreaseSamplingRate { new_rate: 0.25 },
        status: ActionStatus::Applied,
        detail: "done".into(),
        planned_at: at(0),
        executed_at: Some(at(1)),
    });
    record.record_hash = record.try_compute_hash().expect("hash");
    record
}

#[test]
fn every_field_of_a_remediation_record_is_hashed() {
    let record = remediation_record();
    assert!(record.verify());
    assert!(verify_remediation_chain(std::slice::from_ref(&record)));
    let nano = Duration::nanoseconds(1);
    type Edit<'a> = (&'a str, Box<dyn Fn(&mut RemediationRecord)>);
    let edits: Vec<Edit<'_>> = vec![
        ("id", Box::new(|r| r.id = Uuid::from_u128(1))),
        ("mode", Box::new(|r| r.mode = ExecutionMode::Apply)),
        ("findings", Box::new(|r| r.findings_considered += 1)),
        ("generated_at", Box::new(move |r| r.generated_at += nano)),
        (
            "previous_hash",
            Box::new(|r| r.previous_hash = Some(String::new())),
        ),
        (
            "action id",
            Box::new(|r| r.actions[0].id = Uuid::from_u128(1)),
        ),
        (
            "rule_id",
            Box::new(|r| {
                let c = r.actions[0].rule_id.pop().expect("char");
                r.actions[0].invariant_id.insert(0, c);
            }),
        ),
        (
            "finding_id",
            Box::new(|r| r.actions[0].finding_id = Uuid::from_u128(1)),
        ),
        (
            "invariant_id",
            Box::new(|r| r.actions[0].invariant_id.push('x')),
        ),
        (
            "kind value",
            Box::new(|r| {
                r.actions[0].kind = RemediationKind::IncreaseSamplingRate {
                    new_rate: f64::from_bits(0.25f64.to_bits() + 1),
                }
            }),
        ),
        (
            "not a number",
            Box::new(|r| {
                r.actions[0].kind = RemediationKind::IncreaseSamplingRate { new_rate: f64::NAN }
            }),
        ),
        (
            "status",
            Box::new(|r| r.actions[0].status = ActionStatus::Failed),
        ),
        ("detail", Box::new(|r| r.actions[0].detail.push('x'))),
        (
            "planned_at",
            Box::new(move |r| r.actions[0].planned_at += nano),
        ),
        ("executed_at", Box::new(|r| r.actions[0].executed_at = None)),
    ];
    for (field, edit) in edits {
        let mut edited = record.clone();
        edit(&mut edited);
        assert!(!edited.verify(), "{field}");
    }
}

#[test]
fn the_quantum_engine_accepts_only_its_own_seals() {
    let records = chain(3);
    let engine = || QuantumIntegrityEngine::new(PqHashAlgorithm::Sha256, 1).expect("engine");
    let (mut ours, mut theirs) = (engine(), engine());
    let own = ours.seal(&records).expect("seal");
    let mut foreign = theirs.seal(&records).expect("seal");
    assert!(ours.verify(&records, &own));
    assert!(!ours.verify(&records, &foreign));
    foreign.signing_key_id = ours.signing_key_id();
    assert!(!ours.verify(&records, &foreign));

    // A result changed with the stored hash kept.
    let mut forged = records.clone();
    forged[1].result = crate::DecisionResult::Void {
        reason: "forged".into(),
    };
    assert!(!ours.verify(&forged, &own));
    assert!(!own.verify_consistency(&forged));
    assert!(
        !crate::quantum::PqHashChain::from_records(&records, PqHashAlgorithm::Sha256)
            .verify(&forged)
    );

    // Leaf numbers beyond the tree.
    let mut beyond = own.clone();
    beyond.pq_signature.leaf_index += 2;
    assert!(!ours.verify(&records, &beyond));

    // Seals of a rotated and of an exhausted key stay valid.
    ours.rotate_signing_key().expect("rotate");
    assert!(ours.verify(&records, &own));
    for _ in 0..2 {
        let seal = ours.seal(&records).expect("seal");
        assert!(ours.verify(&records, &seal));
    }
    assert!(ours.seal(&records).is_err());
}

/// What 0.1.6 wrote for a package holding `record`.
fn legacy_package(record: AuditRecord) -> EvidencePackage {
    let polynomial = |text: &str| {
        let hash = text
            .bytes()
            .fold(0u64, |h, b| h.wrapping_mul(31).wrapping_add(u64::from(b)));
        format!("{hash:x}")
    };
    let mut package = EvidencePackage::new(
        "CASE".into(),
        EvidenceCollector {
            id: "i".into(),
            name: "n".into(),
            organization: "o".into(),
            contact: None,
        },
    );
    let item_hash = polynomial(&serde_json::to_string(&record).expect("json"));
    package.items.push(EvidenceItem {
        id: Uuid::from_u128(3),
        item_type: EvidenceType::AuditRecord,
        description: "d".into(),
        audit_record: Some(record),
        file_path: None,
        item_hash: item_hash.clone(),
        collected_at: at(0),
    });
    package.package_hash = polynomial(&format!(
        "{}CASE{}{item_hash}",
        package.id,
        package.created_at.timestamp()
    ));
    package
}

#[test]
fn a_record_edited_in_a_016_package_is_not_migrated() {
    let mut record = legacy_chain(1).remove(0);
    for (key, value) in [("a", "1"), ("b", "2"), ("c", "3")] {
        record.context.metadata.insert(key.into(), value.into());
    }
    let package = legacy_package(record);
    assert!(package.verify_legacy_v016());
    // Reading it back changes the order of the maps.
    for _ in 0..8 {
        let text = package.to_json().expect("json");
        let mut read: EvidencePackage = serde_json::from_str(&text).expect("read");
        assert!(read.verify_legacy_v016());
        read.migrate_v016().expect("migrate");
        assert!(read.verify());
    }
    type Edit = Box<dyn Fn(&mut AuditRecord)>;
    let edits: [Edit; 3] = [
        Box::new(|r| r.statute_id = "forged".into()),
        // 0.1.6 record hashes do not cover the context; the item hash does.
        Box::new(|r| {
            r.context.metadata.insert("a".into(), "9".into());
        }),
        Box::new(|r| r.record_hash = "1".into()),
    ];
    for (n, edit) in edits.iter().enumerate() {
        let mut edited = package.clone();
        edit(edited.items[0].audit_record.as_mut().expect("record"));
        assert!(!edited.verify_legacy_v016(), "{n}");
        assert!(
            matches!(edited.migrate_v016(), Err(AuditError::TamperDetected(_))),
            "{n}"
        );
    }
}

#[test]
fn one_key_is_one_witness() {
    let key = SigningKey::from_ed25519_seed(&[7; 32]).expect("key");
    let mut keys = WitnessKeys::new();
    keys.register("w1", key.public_key().clone(), Validity::unbounded())
        .expect("first");
    keys.register("w1", key.public_key().clone(), Validity::unbounded())
        .expect("the same again");
    assert!(
        keys.register("w2", key.public_key().clone(), Validity::unbounded())
            .is_err(),
        "one key under two ids"
    );
    let now = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
    assert!(
        keys.register(
            "w1",
            key.public_key().clone(),
            Validity::unbounded().until(now)
        )
        .is_err(),
        "another validity"
    );
    let record = chain(1).remove(0);
    let sign = |id: &str| {
        SimpleWitnessSigner::with_key(
            id.into(),
            id.into(),
            SigningKey::from_ed25519_seed(&[7; 32]).expect("key"),
        )
        .with_clock(std::sync::Arc::new(legalis_core::clock::FixedClock::new(
            at(0),
        )))
        .try_sign(&record)
        .expect("sign")
    };
    let (one, two) = (sign("w1"), sign("w2"));
    assert!(
        NotarizationPolicy::new(2)
            .check(&record, &[&one, &two], &keys, now)
            .is_err()
    );
    let mut custodians = crate::evidence::CustodianKeys::new();
    custodians
        .register("c1", key.public_key().clone(), Validity::unbounded())
        .expect("first");
    assert!(
        custodians
            .register("c2", key.public_key().clone(), Validity::unbounded())
            .is_err()
    );
}

#[test]
fn stored_confirmations_are_not_believed() {
    let record = chain(1).remove(0);
    let anchor = BlockchainAnchor::new(
        record.id,
        BlockchainNetwork::Bitcoin,
        "ab".repeat(32),
        record.record_hash.clone(),
    )
    .with_block(1, "cd".repeat(32))
    .with_confirmations(100);
    let mut registry = AnchorRegistry::new();
    registry.add_anchor(anchor);
    for registry in [
        registry.clone(),
        serde_json::from_str(&serde_json::to_string(&registry).expect("json")).expect("read"),
    ] {
        assert!(!registry.is_record_anchored(record.id, 1));
        assert!(!registry.is_record_anchored(record.id, 0));
        assert_eq!(registry.confirmed_anchor_count(1), 0);
    }
}

#[test]
fn new_hashes_end_the_verification_of_an_image() {
    let mut image = ForensicImage::new(
        "disk".into(),
        ImageFormat::DD,
        "unused".into(),
        3,
        "by".into(),
        "tool".into(),
    );
    image
        .record_image_hashes_from(&mut &b"abc"[..])
        .expect("record");
    assert!(
        image
            .verify_image_from(&mut &b"abc"[..])
            .expect("verify")
            .is_verified()
    );
    assert!(image.verified);
    image.set_hashes(None, None, Some("00".repeat(32)));
    assert!(!image.verified);
    assert!(image.generate_report().contains("Verified: NO"));
}

#[test]
fn debug_output_leaves_secrets_out() {
    use crate::quantum::{LamportKeyPair, MerkleSignatureScheme, QuantumKeyStore, wots_keygen};
    let seed = [0xA7u8; 32];
    let algorithm = PqHashAlgorithm::Sha256;
    let mut store = QuantumKeyStore::new();
    let id = store
        .generate_from_seed(algorithm, 1, &seed, None)
        .expect("key");
    let lamport = LamportKeyPair::from_seed(algorithm, &seed);
    let scheme = MerkleSignatureScheme::from_seed(algorithm, 1, &seed).expect("scheme");
    let texts = [
        format!("{store:?}"),
        format!("{:?}", store.get(id).expect("key")),
        format!("{scheme:?}"),
        format!("{:?}", lamport.secret),
        format!("{:?}", wots_keygen(algorithm, &seed).0),
    ];
    for text in texts {
        assert!(!text.contains("167, 167"), "{text}");
        assert!(!text.contains("seed") && !text.contains("values"), "{text}");
    }
}

//! Regression tests of slice 06: each one failed on the 0.1.6 code (run
//! before the change) and passes now.

use crate::custody::{CustodyChain, CustodyEvent, CustodyHandler, CustodyRecord};
use crate::integrity::witness::{SimpleWitnessSigner, WitnessSignature};
use crate::privacy::selective_disclosure::SelectiveDisclosure;
use crate::{Actor, AuditRecord, DecisionContext, DecisionResult, EventType};
use std::collections::HashMap;
use uuid::Uuid;

fn record() -> AuditRecord {
    AuditRecord::new(
        EventType::AutomaticDecision,
        Actor::System {
            component: "probe".into(),
        },
        "statute-1".into(),
        Uuid::new_v4(),
        DecisionContext::default(),
        DecisionResult::Deterministic {
            effect_applied: "ok".into(),
            parameters: HashMap::new(),
        },
        None,
    )
}

fn handler() -> CustodyHandler {
    CustodyHandler {
        id: "H1".into(),
        name: "Hana".into(),
        role: "Investigator".into(),
        organization: "Org".into(),
    }
}

#[test]
fn probe_custody_location_edit_is_detected() {
    let mut r = CustodyRecord::new(
        Uuid::new_v4(),
        CustodyEvent::Collected,
        handler(),
        "Room A".into(),
        None,
        None,
    );
    r.location = "Room B".into();
    r.notes = Some("changed".into());
    assert!(!r.verify(), "a changed location must not verify");
}

#[test]
fn probe_custody_garbage_signature_is_rejected() {
    let id = Uuid::new_v4();
    let mut chain = CustodyChain::new(id);
    let mut r = CustodyRecord::new(
        id,
        CustodyEvent::Collected,
        handler(),
        "Room A".into(),
        None,
        None,
    );
    r.sign("not a signature".into());
    let added = chain.add_record(r);
    assert!(
        added.is_err() || chain.verify_integrity().is_err(),
        "garbage signature passed"
    );
}

#[test]
fn probe_witness_garbage_is_rejected() {
    let rec = record();
    let sig = WitnessSignature::new(
        rec.id,
        "w".into(),
        "W".into(),
        "ed25519".into(),
        "garbage".into(),
        "garbage".into(),
    );
    assert!(!sig.verify(&rec));
}

#[test]
fn probe_witness_tampered_record_is_rejected() {
    let mut rec = record();
    let sig = SimpleWitnessSigner::new("w".into(), "W".into()).sign(&rec);
    rec.statute_id = "statute-2".into();
    rec.try_relink(None).expect("relink");
    assert!(
        !sig.verify(&rec),
        "signature still verifies a changed record"
    );
}

#[test]
fn probe_selective_commitments_depend_on_the_key() {
    let rec = record();
    let a = SelectiveDisclosure::new(vec![1; 32]).commit_record(&rec);
    let b = SelectiveDisclosure::new(vec![9; 32]).commit_record(&rec);
    assert!(a.commitments.contains_key("statute_id"));
    assert_ne!(
        a.commitments.get("statute_id"),
        b.commitments.get("statute_id"),
        "commitments are computable without the key"
    );
}

#[test]
fn probe_selective_disclosure_without_salt_is_rejected() {
    let rec = record();
    let sd = SelectiveDisclosure::new(vec![1; 32]);
    let mut committed = sd.commit_record(&rec);
    let mut proof = sd
        .disclose_fields(&rec, &mut committed, &["statute_id"])
        .expect("disclose");
    proof.proofs.clear();
    assert!(!sd.verify_disclosure(&committed, &proof).expect("verify"));
}

// The 0.1.6 form of this probe called S3Storage::new(config), which
// succeeded without any I/O; open_with is the same constructor with
// proxies and retries off.
#[cfg(feature = "blob-s3")]
#[test]
fn probe_s3_storage_does_no_io() {
    use crate::storage::AuditStorage;
    use crate::storage::s3::{S3Config, S3Storage};
    let config = S3Config::minio(
        "http://127.0.0.1:1".into(),
        "bucket".into(),
        "AKID".into(),
        "secret".into(),
    );
    let options = crate::storage::s3::S3StorageOptions::new()
        .http_options(legalis_net::HttpClientOptions::new().no_proxy())
        .retry_policy(legalis_net::http::RetryPolicy::no_retries());
    let result = S3Storage::open_with(config, options).and_then(|mut s| s.store(record()));
    assert!(
        result.is_err(),
        "store to an unreachable endpoint succeeded"
    );
}

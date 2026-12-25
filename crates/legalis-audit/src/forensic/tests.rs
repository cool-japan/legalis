#![allow(deprecated)]

use super::*;
use crate::chain::tests::sample;
use chrono::TimeZone;
use legalis_core::clock::FixedClock;
use legalis_crypto::rand::DeterministicRng;
use legalis_crypto::sign::{SignatureAlgorithm, SigningKey, TrustStore, Validity};
use std::time::SystemTime;

fn key(seed: u8) -> SigningKey {
    SigningKey::generate_with(
        SignatureAlgorithm::default(),
        &mut DeterministicRng::from_seed([seed; 32]),
    )
    .unwrap()
}

fn trust_of(keys: &[&SigningKey]) -> TrustStore {
    let mut trust = TrustStore::new();
    for k in keys {
        trust
            .insert(k.public_key().clone(), Validity::unbounded())
            .unwrap();
    }
    trust
}

fn chain(n: usize) -> Vec<AuditRecord> {
    let mut out: Vec<AuditRecord> = Vec::new();
    for i in 0..n {
        let mut r = sample(i + 1);
        r.relink(out.last().map(|p| p.record_hash.clone()));
        out.push(r);
    }
    out
}

fn export_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 24, 15, 0, 0)
        .single()
        .unwrap()
}

fn now() -> SystemTime {
    SystemTime::from(export_time())
}

fn metadata(records: &[AuditRecord]) -> EvidenceMetadata {
    EvidenceMetadata::for_records(
        records,
        "JP-13",
        "Litigation hold",
        "Records Office",
        "records@office.invalid",
        "Court order 2026-17",
    )
    .unwrap()
    .with_case_reference("CASE-2026-001")
}

fn exporter(records: Vec<AuditRecord>) -> ForensicExporter {
    let meta = metadata(&records);
    ForensicExporter::new(records)
        .with_metadata(meta)
        .with_clock(Arc::new(FixedClock::new(export_time())))
}

fn report() -> ComplianceReport {
    ComplianceReport {
        total_decisions: 3,
        automatic_decisions: 3,
        discretionary_decisions: 0,
        human_overrides: 0,
        integrity_verified: true,
        generated_at: export_time(),
    }
}

/// Value computed independently with python3 hashlib:
///
/// ```text
/// d = b"legalis/audit/forensic-records/v1"
/// leaf(i, h) = sha256(b"\x00" + d + b"\x00" + uuid.UUID(int=i).bytes + h.encode())
/// node(a, b) = sha256(b"\x01" + a + b)
/// node(node(node(l1, l2), node(l3, l4)), l5).hex()
/// ```
#[test]
fn the_merkle_root_matches_an_independent_computation() {
    let records: Vec<AuditRecord> = ["aa", "bb", "cc", "dd", "ee"]
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let mut r = sample(i + 1);
            r.id = Uuid::from_u128(i as u128 + 1);
            r.record_hash = format!("sha256:{h}");
            r
        })
        .collect();
    assert_eq!(
        forensic_records_root(&records).unwrap(),
        "sha256:e4669f1f181c2cd3db944a92704c10f5abd6e031f8cbe601dc2c4c7999f0feca"
    );
    assert!(forensic_records_root(&[]).is_err());
}

#[test]
fn the_chain_check_recomputes_hashes_and_links() {
    let package = exporter(chain(3)).export().unwrap();
    assert!(package.integrity.chain_verified);
    assert_eq!(package.exported_at, export_time());
    assert!(package.signature.is_none());
    package.verify_integrity().unwrap();

    // A record edited without re-hashing: exported, but not verified.
    let mut tampered = chain(3);
    tampered[1].statute_id = "edited".into();
    let package = exporter(tampered.clone()).export().unwrap();
    assert!(!package.integrity.chain_verified);
    package.verify_integrity().unwrap();

    // A record edited and re-hashed breaks the next link.
    let mut rehashed = chain(3);
    rehashed[1].statute_id = "edited".into();
    let prev = rehashed[1].previous_hash.clone();
    rehashed[1].relink(prev);
    assert!(
        !exporter(rehashed)
            .export()
            .unwrap()
            .integrity
            .chain_verified
    );

    // Reordered records.
    let mut swapped = chain(3);
    swapped.swap(1, 2);
    assert!(!exporter(swapped).export().unwrap().integrity.chain_verified);

    // A segment from the middle of a chain needs its predecessor.
    let full = chain(4);
    let segment = full[2..].to_vec();
    assert!(
        !exporter(segment.clone())
            .export()
            .unwrap()
            .integrity
            .chain_verified
    );
    let anchored = exporter(segment.clone())
        .continuing_after(full[1].record_hash.clone())
        .export()
        .unwrap();
    assert!(anchored.integrity.chain_verified);
    anchored.verify_integrity().unwrap();
    assert!(
        !exporter(segment)
            .continuing_after(full[0].record_hash.clone())
            .export()
            .unwrap()
            .integrity
            .chain_verified
    );

    // A forged claim is detected on verification.
    let mut forged = exporter(tampered).export().unwrap();
    forged.integrity.chain_verified = true;
    assert!(matches!(
        forged.verify_integrity(),
        Err(AuditError::TamperDetected(_))
    ));
}

#[test]
fn a_signed_package_verifies_only_under_the_signers_key_and_unchanged() {
    let signer = key(1);
    let package = exporter(chain(3))
        .export_with(&ForensicExportOptions::new().sign_with(&signer))
        .unwrap();
    let signature = package.signature.clone().unwrap();
    assert!(signature.starts_with(PACKAGE_SIGNATURE_PREFIX));
    assert_eq!(
        package
            .verify_signature(&trust_of(&[&signer]), now())
            .unwrap(),
        signer.key_id()
    );
    assert!(
        package
            .verify_signature(&trust_of(&[&key(2)]), now())
            .is_err()
    );

    let mut changes = Vec::new();
    let mut p = package.clone();
    p.metadata.contact = "someone@else.invalid".into();
    changes.push(p);
    let mut p = package.clone();
    p.metadata.case_reference = Some("CASE-OTHER".into());
    changes.push(p);
    let mut p = package.clone();
    p.exported_at += chrono::Duration::seconds(1);
    changes.push(p);
    let mut p = package.clone();
    p.chain_of_custody.push(
        CustodyEvent::for_records(
            &p.records,
            export_time(),
            CustodyEventType::Access,
            "intruder",
            "none",
            "added later",
        )
        .unwrap(),
    );
    changes.push(p);
    let mut p = package.clone();
    p.records[0].statute_id = "edited".into();
    changes.push(p);
    for (i, changed) in changes.iter().enumerate() {
        assert!(
            changed
                .verify_signature(&trust_of(&[&signer]), now())
                .is_err(),
            "change {i} accepted"
        );
    }

    // 0.1.6 packages were never signed.
    let unsigned = exporter(chain(1)).export().unwrap();
    assert!(
        unsigned
            .verify_signature(&trust_of(&[&signer]), now())
            .is_err()
    );
    let mut text_sig = unsigned.clone();
    text_sig.signature = Some("signed-by-me".into());
    assert!(
        text_sig
            .verify_signature(&trust_of(&[&signer]), now())
            .is_err()
    );
}

#[test]
fn witnesses_sign_the_content_and_their_statement() {
    let (a, b) = (key(3), key(4));
    let package = exporter(chain(2))
        .export_with(
            &ForensicExportOptions::new()
                .sign_with(&a)
                .witness("w-1", "Notary One", &a)
                .witness("w-2", "Notary Two", &b),
        )
        .unwrap();
    assert_eq!(package.integrity.witness_signatures.len(), 2);
    assert_eq!(
        package.integrity.witness_signatures[1].signed_at,
        export_time()
    );
    assert_eq!(
        package
            .verify_witnesses(&trust_of(&[&a, &b]), now())
            .unwrap(),
        vec![a.key_id(), b.key_id()]
    );
    assert!(package.verify_witnesses(&trust_of(&[&a]), now()).is_err());

    let mut renamed = package.clone();
    renamed.integrity.witness_signatures[0].witness_name = "Somebody".into();
    assert!(
        renamed
            .verify_witnesses(&trust_of(&[&a, &b]), now())
            .is_err()
    );
    let mut swapped = package.clone();
    swapped.integrity.witness_signatures.swap(0, 1);
    swapped.integrity.witness_signatures[0].witness_id = "w-1".into();
    assert!(
        swapped
            .verify_witnesses(&trust_of(&[&a, &b]), now())
            .is_err()
    );
    // A witness signature is not a package signature.
    let mut moved = package.clone();
    moved.signature = Some(package.integrity.witness_signatures[0].signature.replacen(
        WITNESS_SIGNATURE_PREFIX,
        PACKAGE_SIGNATURE_PREFIX,
        1,
    ));
    assert!(moved.verify_signature(&trust_of(&[&a, &b]), now()).is_err());

    let plain = exporter(chain(1)).export().unwrap();
    assert!(plain.verify_witnesses(&trust_of(&[&a]), now()).is_err());
}

#[test]
fn metadata_must_be_supplied_and_match_the_records() {
    assert!(ForensicExporter::new(chain(1)).export().is_err());
    let records = chain(2);

    let mut m = metadata(&records);
    m.contact = String::new();
    assert!(
        ForensicExporter::new(records.clone())
            .with_metadata(m)
            .export()
            .is_err()
    );
    let mut m = metadata(&records);
    m.record_count = 5;
    assert!(
        ForensicExporter::new(records.clone())
            .with_metadata(m)
            .export()
            .is_err()
    );
    let mut m = metadata(&records);
    m.time_range.start = records[0].timestamp + chrono::Duration::seconds(1);
    assert!(
        ForensicExporter::new(records.clone())
            .with_metadata(m)
            .export()
            .is_err()
    );
    assert!(EvidenceMetadata::for_records(&[], "a", "b", "c", "d", "e").is_err());
    assert!(EvidenceMetadata::for_records(&records, "a", "b", "", "d", "e").is_err());

    let m = metadata(&records);
    assert_eq!(m.record_count, 2);
    assert_eq!(m.format_version, EVIDENCE_METADATA_FORMAT_VERSION);
    let package = ForensicExporter::new(records)
        .with_metadata(m)
        .with_jurisdiction("JP".into())
        .with_case_reference("CASE-9".into())
        .export()
        .unwrap();
    assert_eq!(package.metadata.jurisdiction, "JP");
    assert_eq!(package.metadata.case_reference.as_deref(), Some("CASE-9"));
}

#[test]
fn the_0_1_6_text_exports_refuse_instead_of_inventing_metadata() {
    let records = chain(1);
    let err = export_forensic_json(&records, &report(), Some("C".into()), "US".into()).unwrap_err();
    assert!(err.is_not_configured());
    assert!(err.to_string().contains("export_forensic_json_package"));
    let err = export_forensic_xml(&records, &report(), None, "US".into()).unwrap_err();
    assert!(err.is_not_configured());
}

#[test]
fn renderings_carry_the_package_and_escape_text() {
    let mut records = chain(2);
    records[0].statute_id = "<Art. 6 & \"7\">".into();
    records[0].relink(None);
    let prev = records[0].record_hash.clone();
    records[1].relink(Some(prev));
    let signer = key(5);
    let package = exporter(records)
        .add_custody_event(
            CustodyEvent::for_records(
                &chain(2),
                export_time(),
                CustodyEventType::Collection,
                "Clerk <A>",
                "Clerk",
                "collected",
            )
            .unwrap(),
        )
        .export_with(&ForensicExportOptions::new().sign_with(&signer))
        .unwrap();

    let json = export_forensic_json_package(&package, &report()).unwrap();
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        value["export_certification"]["certified_by"],
        "Records Office"
    );
    assert_eq!(value["export_certification"]["signed"], true);
    assert_eq!(value["export_certification"]["integrity_verified"], true);
    assert!(!json.contains("example.com"));
    // The package survives the JSON round trip and still verifies.
    let back: CourtAdmissiblePackage =
        serde_json::from_value(value["forensic_package"].clone()).unwrap();
    back.verify_signature(&trust_of(&[&signer]), now()).unwrap();

    let xml = export_forensic_xml_package(&package, &report()).unwrap();
    assert!(xml.contains("<ForensicAuditEvidence version=\"2\">"));
    assert!(xml.contains(&format!(
        "<MerkleRoot>{}</MerkleRoot>",
        package.integrity.merkle_root
    )));
    assert!(xml.contains("<ChainVerified>true</ChainVerified>"));
    assert!(xml.contains("<Contact>records@office.invalid</Contact>"));
    assert!(xml.contains("&lt;Art. 6 &amp; &quot;7&quot;&gt;"));
    assert!(xml.contains("<Actor>Clerk &lt;A&gt;</Actor>"));
    assert!(!xml.contains("<Art."));
    assert!(!xml.contains("example.com"));
    assert_eq!(render::escape_for_tests("a\u{0}b"), "a\u{FFFD}b");
}

#[test]
fn custody_events_carry_the_package_root() {
    let records = chain(3);
    let event = CustodyEvent::for_records(
        &records,
        export_time(),
        CustodyEventType::Export,
        "System",
        "Exporter",
        "exported",
    )
    .unwrap();
    let package = exporter(records).add_custody_event(event).export().unwrap();
    assert_eq!(
        package.chain_of_custody[0].evidence_hash,
        package.integrity.merkle_root
    );
}

struct FailingTimestamper;

impl PackageTimestamper for FailingTimestamper {
    fn timestamp_package(&self, _digest: &[u8; 32]) -> AuditResult<TimestampToken> {
        Err(AuditError::not_configured("time-stamp authority URL"))
    }
}

#[test]
fn a_failing_time_stamp_fails_the_export() {
    let err = exporter(chain(1))
        .export_with(&ForensicExportOptions::new().timestamp_with(&FailingTimestamper))
        .unwrap_err();
    assert!(err.is_not_configured());
}

/// A package written by 0.1.6 (polynomial "Merkle root", no tokens).
#[test]
fn packages_written_by_0_1_6_do_not_verify() {
    let mut package = exporter(chain(2)).export().unwrap();
    package.integrity.merkle_root = "5a3f9c0e1d".into();
    assert!(matches!(
        package.verify_integrity(),
        Err(AuditError::TamperDetected(_))
    ));
}

#[cfg(feature = "net")]
mod tsa_tests {
    use super::*;
    use legalis_net::test_util::ManualClock;
    use legalis_net::test_util::tsa::{MockTsa, TsaMisbehaviour};

    fn tsa() -> MockTsa {
        MockTsa::builder()
            .clock(Arc::new(ManualClock::starting_at(now())))
            .start()
            .unwrap()
    }

    fn stamper(tsa: &MockTsa) -> Rfc3161PackageTimestamper {
        Rfc3161PackageTimestamper::from_client(
            "Mock TSA",
            tsa.client_builder().unwrap().build().unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn a_time_stamped_package_verifies_against_the_authority() {
        let tsa = tsa();
        let ts = stamper(&tsa);
        let signer = key(6);
        let package = exporter(chain(2))
            .export_with(
                &ForensicExportOptions::new()
                    .timestamp_with(&ts)
                    .sign_with(&signer),
            )
            .unwrap();
        assert_eq!(tsa.issued(), 1);
        let token = &package.integrity.timestamps[0];
        assert!(token.token.starts_with(TIMESTAMP_TOKEN_PREFIX));
        assert_eq!(token.authority, "Mock TSA");
        assert_eq!(token.issued_at, export_time());
        let verifier = tsa.verifier_builder().build().unwrap();
        assert_eq!(
            package.verify_timestamps(&verifier).unwrap(),
            vec![export_time()]
        );
        package
            .verify_signature(&trust_of(&[&signer]), now())
            .unwrap();

        // The token is bound to this package's content.
        let other = exporter(chain(3))
            .export_with(&ForensicExportOptions::new().timestamp_with(&ts))
            .unwrap();
        let mut moved = other.clone();
        moved.integrity.timestamps = package.integrity.timestamps.clone();
        assert!(matches!(
            moved.verify_timestamps(&verifier),
            Err(AuditError::TamperDetected(_))
        ));
        // A changed issue time is detected.
        let mut retimed = package.clone();
        retimed.integrity.timestamps[0].issued_at -= chrono::Duration::days(365);
        assert!(retimed.verify_timestamps(&verifier).is_err());
        // An edited record changes the content digest.
        let mut edited = package.clone();
        edited.metadata.purpose = "changed".into();
        assert!(edited.verify_timestamps(&verifier).is_err());
        // Another authority's trust anchors do not accept it.
        let stranger = MockTsa::builder()
            .clock(Arc::new(ManualClock::starting_at(now())))
            .start()
            .unwrap();
        assert!(
            package
                .verify_timestamps(&stranger.verifier_builder().build().unwrap())
                .is_err()
        );
        // No tokens, or a 0.1.6 placeholder token.
        assert!(
            exporter(chain(1))
                .export()
                .unwrap()
                .verify_timestamps(&verifier)
                .is_err()
        );
        let mut placeholder = package.clone();
        placeholder.integrity.timestamps[0].token = "simplified".into();
        assert!(placeholder.verify_timestamps(&verifier).is_err());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn misbehaving_authorities_fail_the_export_and_the_async_path_works() {
        let tsa = tsa();
        let ts = stamper(&tsa);
        for fault in [
            TsaMisbehaviour::WrongImprint,
            TsaMisbehaviour::BadSignature,
            TsaMisbehaviour::UntrustedSigner,
        ] {
            tsa.misbehave(fault.clone());
            assert!(
                exporter(chain(1))
                    .export_with(&ForensicExportOptions::new().timestamp_with(&ts))
                    .is_err(),
                "{fault:?} accepted"
            );
        }
        tsa.behave();
        let package = exporter(chain(1)).export().unwrap();
        let token = ts
            .timestamp_package_async(&package.content_digest().unwrap())
            .await
            .unwrap();
        let mut stamped = package;
        stamped.integrity.timestamps.push(token);
        stamped
            .verify_timestamps(&tsa.verifier_builder().build().unwrap())
            .unwrap();
    }
}

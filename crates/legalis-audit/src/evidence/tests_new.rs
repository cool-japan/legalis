//! Tests of the 0.1.7 behaviour: real hashes, seals, custody links,
//! image verification and exports.

use super::*;
use crate::AuditError;
use chrono::TimeZone;
use legalis_crypto::kem::{KemAlgorithm, RecipientSecretKey};
use oxiarc_archive::zip::ZipReader;
use std::io::Cursor;
use std::time::SystemTime;

fn fixed_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 24, 9, 0, 0)
        .single()
        .expect("time")
}

/// The fixed verification time of these tests.
fn at() -> SystemTime {
    SystemTime::from(fixed_time() + chrono::Duration::days(1))
}

fn package_with_record() -> EvidencePackage {
    let mut package = EvidencePackage::new("CASE-001".to_string(), create_test_collector());
    package
        .add_audit_record(create_test_record(), "decision".to_string())
        .expect("add");
    package
        .add_metadata("court".to_string(), "Tokyo District".to_string())
        .expect("metadata");
    package
}

fn trust_of(key: &SigningKey) -> TrustStore {
    let mut trust = TrustStore::new();
    trust
        .insert(key.public_key().clone(), Validity::unbounded())
        .expect("trust");
    trust
}

#[test]
fn package_hash_is_sha256_and_covers_every_field() {
    let package = package_with_record();
    assert!(package.package_hash.starts_with("sha256:"));
    assert_eq!(package.package_hash.len(), "sha256:".len() + 64);
    assert!(package.items[0].item_hash.starts_with("sha256:"));
    assert!(package.verify());

    type Mutation = Box<dyn Fn(&mut EvidencePackage)>;
    let mutations: Vec<Mutation> = vec![
        Box::new(|p| p.case_id.push('X')),
        Box::new(|p| p.collector.name.push('X')),
        Box::new(|p| p.created_at += chrono::Duration::nanoseconds(1)),
        Box::new(|p| p.items[0].description.push('X')),
        Box::new(|p| p.items[0].collected_at += chrono::Duration::seconds(1)),
        Box::new(|p| {
            p.metadata.insert("court".into(), "Osaka".into());
        }),
        Box::new(|p| p.sealed = true),
    ];
    for (n, mutate) in mutations.iter().enumerate() {
        let mut p = package.clone();
        mutate(&mut p);
        assert!(!p.verify(), "mutation {n} not detected");
        assert!(matches!(p.try_verify(), Err(AuditError::TamperDetected(_))));
    }
}

#[test]
fn an_edited_record_inside_an_item_is_detected_even_with_a_recomputed_package_hash() {
    let mut package = package_with_record();
    if let Some(record) = package.items[0].audit_record.as_mut() {
        record.statute_id = "statute-forged".into();
    }
    package.package_hash = package.try_compute_hash().expect("hash");
    assert!(matches!(
        package.try_verify(),
        Err(AuditError::TamperDetected(m)) if m.contains("item")
    ));
}

#[test]
fn packages_written_by_016_are_recognised_and_can_be_migrated() {
    let mut package = EvidencePackage::new("CASE-001".to_string(), create_test_collector());
    package.id = Uuid::from_u128(1);
    package.created_at = fixed_time();
    package.metadata.insert("a".into(), "1".into());
    package.metadata.insert("b".into(), "2".into());
    // The 0.1.6 checksum of these fields, computed independently with
    // python3 (h = h * 31 + byte over id, case id, creation second and the
    // sorted metadata).
    package.package_hash = "e14eddebe0de8cff".into();
    assert!(!package.verify());
    assert!(package.try_verify().unwrap_err().is_legacy_hash());
    assert!(package.verify_legacy_v016());
    let mut forged = package.clone();
    forged.case_id = "CASE-002".into();
    assert!(!forged.verify_legacy_v016());
    assert!(forged.migrate_v016().is_err());
    package.migrate_v016().expect("migrate");
    assert!(package.verify());
}

#[test]
fn seals_are_signatures_checked_against_trusted_keys() {
    let key = signing_key();
    let mut package = package_with_record();
    package.seal_with(&key).expect("seal");
    assert_eq!(
        package
            .verify_seal(&trust_of(&key), at())
            .expect("seal verifies"),
        key.key_id()
    );
    // Another key's holder is not trusted.
    let other = signing_key();
    assert!(package.verify_seal(&trust_of(&other), at()).is_err());
    // Content changed after sealing, hash recomputed: the seal fails.
    let mut edited = package.clone();
    edited.metadata.insert("court".into(), "Osaka".into());
    edited.package_hash = edited.try_compute_hash().expect("hash");
    assert!(edited.verify());
    assert!(matches!(
        edited.verify_seal(&trust_of(&key), at()),
        Err(AuditError::TamperDetected(_))
    ));
    // A 0.1.6 seal (free text) is not a seal.
    let mut free = package_with_record();
    free.sealed = true;
    free.signature = Some("test-signature".into());
    free.package_hash = free.try_compute_hash().expect("hash");
    assert!(free.verify_seal(&trust_of(&key), at()).is_err());
    // Unsealed packages have no seal.
    assert!(
        package_with_record()
            .verify_seal(&trust_of(&key), at())
            .is_err()
    );
    assert!(package.seal_with(&key).is_err());
}

#[test]
#[allow(deprecated)]
fn the_016_seal_entry_accepts_only_real_signatures() {
    let key = signing_key();
    let mut package = package_with_record();
    assert!(package.seal("test-signature".into()).is_err());
    assert!(!package.sealed);
    let digest = package.seal_digest().expect("digest");
    let signature = key
        .sign(crate::contexts::EVIDENCE_SEAL_SIGNATURE_CONTEXT, &digest)
        .expect("sign");
    package.seal(signature.to_string()).expect("seal");
    assert!(package.verify_seal(&trust_of(&key), at()).is_ok());
}

fn custodian(id: &str) -> Custodian {
    Custodian {
        id: id.to_string(),
        name: format!("Custodian {id}"),
        role: "Technician".to_string(),
        organization: "Lab".to_string(),
    }
}

fn entry(id: &str, minutes: i64, action: CustodyAction) -> CustodyEntry {
    CustodyEntry {
        id: Uuid::from_u128(0xC000 + minutes as u128),
        timestamp: fixed_time() + chrono::Duration::minutes(minutes),
        custodian: custodian(id),
        action,
        location: Some("Room A".into()),
        notes: None,
        signature: Some("caller text".into()),
    }
}

fn linked_chain() -> ChainOfCustody {
    let mut chain = ChainOfCustody::new(Uuid::from_u128(7), "Disk".into());
    chain.add_entry(entry("C1", 0, CustodyAction::Collected));
    chain.add_entry(entry(
        "C2",
        5,
        CustodyAction::Transferred {
            from: "C1".into(),
            to: "C2".into(),
        },
    ));
    chain.add_entry(entry(
        "C2",
        9,
        CustodyAction::Analyzed {
            method: "dd".into(),
        },
    ));
    chain
}

#[test]
fn custody_links_detect_edits_insertions_removals_and_reordering() {
    let chain = linked_chain();
    assert!(chain.validate());
    assert!(chain.intact);
    let report = chain.try_validate().expect("valid");
    assert_eq!((report.entries, report.signed_entries), (3, 0));
    assert_eq!(chain.head(), Some(report.head.clone()));
    assert!(chain.entries.iter().all(|e| {
        e.signature
            .as_deref()
            .is_some_and(|s| s.starts_with(CUSTODY_LINK_PREFIX))
    }));

    let mut edited = chain.clone();
    edited.entries[1].notes = Some("rewritten".into());
    assert!(!edited.validate());
    let mut description = chain.clone();
    description.description = "Other disk".into();
    assert!(!description.validate());
    let mut removed = chain.clone();
    removed.entries.remove(1);
    assert!(!removed.validate());
    let mut reordered = chain.clone();
    reordered.entries.swap(1, 2);
    assert!(!reordered.validate());
    let mut inserted = chain.clone();
    inserted
        .entries
        .insert(1, entry("C9", 1, CustodyAction::Sealed));
    assert!(!inserted.validate());
    assert!(chain.generate_report().contains("LINKED"));
    assert!(edited.generate_report().contains("BROKEN"));
}

#[test]
fn chains_written_by_016_do_not_validate_until_migrated() {
    let mut chain = ChainOfCustody::new(Uuid::from_u128(8), "Disk".into());
    let mut a = entry("C1", 0, CustodyAction::Collected);
    a.signature = None;
    let mut b = entry("C2", 3, CustodyAction::Sealed);
    b.signature = None;
    chain.entries = vec![a, b];
    assert!(!chain.validate());
    assert_eq!(chain.migrate_v016().expect("migrate"), 2);
    assert!(chain.validate());
    assert!(chain.migrate_v016().is_err());
}

#[test]
fn custodian_signatures_are_checked_against_the_custodians_keys() {
    let (k1, k2) = (signing_key(), signing_key());
    let mut keys = CustodianKeys::new();
    keys.register("C1", k1.public_key().clone(), Validity::unbounded())
        .expect("register");
    keys.register("C2", k2.public_key().clone(), Validity::unbounded())
        .expect("register");
    let now = at();

    let mut chain = ChainOfCustody::new(Uuid::from_u128(9), "Disk".into());
    chain
        .add_signed_entry(entry("C1", 0, CustodyAction::Collected), &k1)
        .expect("sign");
    chain
        .add_signed_entry(entry("C2", 4, CustodyAction::Sealed), &k2)
        .expect("sign");
    let report = chain.validate_with(&keys, now).expect("valid");
    assert_eq!(report.signed_entries, 2);

    // Signed by a key that is not the custodian's.
    let mut wrong = ChainOfCustody::new(Uuid::from_u128(9), "Disk".into());
    wrong
        .add_signed_entry(entry("C1", 0, CustodyAction::Collected), &k1)
        .expect("sign");
    wrong
        .add_signed_entry(entry("C2", 4, CustodyAction::Sealed), &k1)
        .expect("sign");
    assert!(wrong.validate());
    assert!(wrong.validate_with(&keys, now).is_err());

    // An unsigned entry.
    let mut unsigned = chain.clone();
    unsigned.add_entry(entry(
        "C2",
        8,
        CustodyAction::Stored {
            location: "B".into(),
        },
    ));
    assert!(unsigned.validate());
    assert!(unsigned.validate_with(&keys, now).is_err());

    // A whole chain rewritten without keys passes the keyless check, not
    // the signature check.
    let mut rewritten = ChainOfCustody::new(Uuid::from_u128(9), "Disk".into());
    for mut e in chain.entries.clone() {
        e.location = Some("Elsewhere".into());
        rewritten.add_entry(e);
    }
    assert!(rewritten.validate());
    assert!(rewritten.validate_with(&keys, now).is_err());

    // A revoked key no longer verifies.
    let mut revoked = keys.clone();
    revoked
        .revoke("C2", now - std::time::Duration::from_secs(60))
        .expect("revoke");
    assert!(chain.validate_with(&revoked, now).is_err());
}

#[test]
fn forensic_images_are_verified_against_the_file() {
    let (path, _guard) = image_file();
    let mut image = ForensicImage::new(
        "Disk".into(),
        ImageFormat::DD,
        path.clone(),
        100_000,
        "tech".into(),
        "dd".into(),
    );
    image.set_hashes(
        Some(IMAGE_MD5.into()),
        Some(IMAGE_SHA1.into()),
        Some(format!("SHA256:{}", IMAGE_SHA256.to_uppercase())),
    );
    let outcome = image.verify_image().expect("verify");
    assert!(outcome.is_verified());
    assert!(image.verified);
    assert_eq!(outcome.bytes_read, 100_000);
    assert_eq!(
        (&outcome.sha256, &outcome.sha1, &outcome.md5),
        (
            &DigestCheck::Match,
            &DigestCheck::Match,
            &DigestCheck::Match
        )
    );

    // One changed byte.
    let mut bytes = image_bytes();
    bytes[54_321] ^= 1;
    std::fs::write(&path, &bytes).expect("write");
    let outcome = image.verify_image().expect("verify");
    assert!(!outcome.is_verified());
    assert!(!image.verified);
    assert!(matches!(outcome.sha256, DigestCheck::Mismatch { .. }));

    // MD5 alone never verifies; a size mismatch never verifies.
    let mut legacy_only = image.clone();
    legacy_only.set_hashes(Some(IMAGE_MD5.into()), None, None);
    let outcome = legacy_only
        .verify_image_from(&mut Cursor::new(image_bytes()))
        .expect("verify");
    assert_eq!(outcome.md5, DigestCheck::Match);
    assert!(!outcome.is_verified());
    let mut sized = image.clone();
    sized.size_bytes = 99_999;
    sized.set_hashes(None, None, Some(IMAGE_SHA256.into()));
    assert!(
        !sized
            .verify_image_from(&mut Cursor::new(image_bytes()))
            .expect("verify")
            .is_verified()
    );

    // A missing file is an error and leaves the image unverified.
    let mut missing = image.clone();
    missing.verified = true;
    missing.file_path = format!("{path}.missing");
    assert!(missing.verify_image().is_err());
    assert!(!missing.verified);
}

#[test]
fn image_hashes_are_recorded_from_the_file() {
    let (path, _guard) = image_file();
    let mut image = ForensicImage::new(
        "Disk".into(),
        ImageFormat::DD,
        path,
        0,
        "t".into(),
        "dd".into(),
    );
    let hashes = image.record_image_hashes().expect("record");
    assert_eq!(hashes.sha256.as_deref(), Some(IMAGE_SHA256));
    assert_eq!(hashes.sha1.as_deref(), Some(IMAGE_SHA1));
    assert_eq!(hashes.md5.as_deref(), Some(IMAGE_MD5));
    assert_eq!(image.size_bytes, 100_000);
    assert!(!image.verified);
    assert!(image.verify_image().expect("verify").is_verified());
}

fn zip_entries(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut reader = ZipReader::new(Cursor::new(bytes.to_vec())).expect("zip opens");
    let entries: Vec<_> = reader.entries().to_vec();
    entries
        .iter()
        .map(|e| (e.name.clone(), reader.extract(e).expect("extract")))
        .collect()
}

#[test]
fn zip_export_holds_the_evidence_and_a_sha256_manifest() {
    let package = package_with_record();
    let chain = linked_chain();
    let custody = vec![chain];
    let workflow = EvidenceExportWorkflow::new(ExportFormat::ZipArchive);
    let bytes = workflow
        .export_bytes(
            &package,
            &EvidenceExportInputs::new().with_custody(&custody),
        )
        .expect("export");
    assert_eq!(&bytes[..2], b"PK");
    let entries = zip_entries(&bytes);
    let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    assert!(names.contains(&"package.json"));
    assert!(names.contains(&"package.txt"));
    assert!(names.iter().any(|n| n.starts_with("custody/0-")));
    let (_, manifest) = entries
        .iter()
        .find(|(n, _)| n == "manifest.json")
        .expect("manifest");
    let manifest: serde_json::Value = serde_json::from_slice(manifest).expect("json");
    assert_eq!(manifest["format"], EVIDENCE_EXPORT_FORMAT);
    assert_eq!(manifest["package_hash"], package.package_hash.as_str());
    let files = manifest["files"].as_array().expect("files");
    assert_eq!(files.len(), entries.len() - 1);
    for file in files {
        let name = file["name"].as_str().expect("name");
        let (_, data) = entries.iter().find(|(n, _)| n == name).expect("entry");
        assert_eq!(
            file["sha256"].as_str(),
            Some(format!("sha256:{}", legalis_crypto::hash::sha256(data).to_hex()).as_str())
        );
        assert_eq!(file["size"].as_u64(), Some(data.len() as u64));
    }
    let (_, json) = entries
        .iter()
        .find(|(n, _)| n == "package.json")
        .expect("package");
    let back: EvidencePackage = serde_json::from_slice(json).expect("parse");
    assert!(back.verify());

    // Without include_custody the chains stay out; compression shrinks it.
    let without = workflow
        .clone()
        .with_custody(false)
        .export_bytes(
            &package,
            &EvidenceExportInputs::new().with_custody(&custody),
        )
        .expect("export");
    assert!(
        !zip_entries(&without)
            .iter()
            .any(|(n, _)| n.starts_with("custody/"))
    );
    let compressed = workflow
        .clone()
        .with_compression(true)
        .export_bytes(
            &package,
            &EvidenceExportInputs::new().with_custody(&custody),
        )
        .expect("export");
    assert!(compressed.len() < bytes.len());
    assert_eq!(zip_entries(&compressed).len(), entries.len());
}

#[test]
fn json_export_is_a_versioned_bundle_and_compression_is_gzip() {
    let package = package_with_record();
    let images = vec![ForensicImage::new(
        "Disk".into(),
        ImageFormat::DD,
        "image.dd".into(),
        1,
        "t".into(),
        "dd".into(),
    )];
    let workflow = EvidenceExportWorkflow::new(ExportFormat::JSON).with_images(true);
    let inputs = EvidenceExportInputs::new().with_images(&images);
    let plain = workflow.export_bytes(&package, &inputs).expect("export");
    let value: serde_json::Value = serde_json::from_slice(&plain).expect("json");
    assert_eq!(value["version"], EVIDENCE_EXPORT_VERSION);
    assert_eq!(value["custody"].as_array().map(Vec::len), Some(0));
    assert_eq!(value["forensic_images"].as_array().map(Vec::len), Some(1));
    let gz = workflow
        .clone()
        .with_compression(true)
        .export_bytes(&package, &inputs)
        .expect("export");
    assert_eq!(&gz[..2], &[0x1f, 0x8b]);
    assert_eq!(oxiarc_deflate::gzip_decompress(&gz).expect("gunzip"), plain);
}

#[test]
fn encrypted_exports_are_sealed_to_the_recipient() {
    let package = package_with_record();
    let recipient = RecipientSecretKey::generate(KemAlgorithm::default()).expect("kem key");
    let workflow = EvidenceExportWorkflow::new(ExportFormat::LegalText).with_encryption(true);
    let err = workflow
        .export_bytes(&package, &EvidenceExportInputs::new())
        .unwrap_err();
    assert!(err.is_not_configured());

    let inputs = EvidenceExportInputs::new().with_recipient(recipient.public_key());
    let sealed = workflow.export_bytes(&package, &inputs).expect("export");
    assert_eq!(&sealed[..4], b"LGSB");
    let text = open_evidence_export(&recipient, &sealed).expect("open");
    assert_eq!(text, package.to_legal_format().into_bytes());
    let mut tampered = sealed.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 1;
    assert!(open_evidence_export(&recipient, &tampered).is_err());
    let stranger = RecipientSecretKey::generate(KemAlgorithm::default()).expect("kem key");
    assert!(open_evidence_export(&stranger, &sealed).is_err());

    let sender = signing_key();
    let signed = workflow
        .export_bytes(&package, &inputs.with_sender(&sender))
        .expect("export");
    let (plain, from) =
        open_evidence_export_from(&recipient, &trust_of(&sender), at(), &signed).expect("open");
    assert_eq!(plain, text);
    assert_eq!(from, sender.key_id());
    assert!(open_evidence_export(&recipient, &signed).is_err());
    assert!(
        open_evidence_export_from(&recipient, &trust_of(&signing_key()), at(), &signed).is_err()
    );
}

#[test]
fn pdf_and_custom_exports_are_real_or_refused() {
    let package = package_with_record();
    let pdf = EvidenceExportWorkflow::new(ExportFormat::PDF)
        .export_bytes(&package, &EvidenceExportInputs::new());
    #[cfg(feature = "pdf")]
    {
        let bytes = pdf.expect("pdf");
        assert_eq!(&bytes[..5], b"%PDF-");
        assert!(bytes.windows(8).any(|w| w == b"CASE-001"));
    }
    #[cfg(not(feature = "pdf"))]
    assert!(pdf.unwrap_err().is_unsupported());
    let custom = EvidenceExportWorkflow::new(ExportFormat::Custom("e01".into()))
        .export_bytes(&package, &EvidenceExportInputs::new());
    assert!(custom.unwrap_err().is_unsupported());
}

#[test]
fn the_text_entry_point_refuses_what_it_cannot_return() {
    let package = package_with_record();
    for workflow in [
        EvidenceExportWorkflow::new(ExportFormat::PDF),
        EvidenceExportWorkflow::new(ExportFormat::ZipArchive),
        EvidenceExportWorkflow::new(ExportFormat::JSON).with_encryption(true),
        EvidenceExportWorkflow::new(ExportFormat::LegalText).with_compression(true),
    ] {
        assert!(workflow.export_package(&package).is_err(), "{workflow:?}");
    }
    assert!(
        EvidenceExportWorkflow::new(ExportFormat::Custom("x".into()))
            .export_package(&package)
            .unwrap_err()
            .is_unsupported()
    );
    let json = EvidenceExportWorkflow::new(ExportFormat::JSON)
        .export_package(&package)
        .expect("json");
    assert!(json.contains("CASE-001"));
}

fn signed_chain() -> (ChainOfCustody, CustodianKeys) {
    let (k1, k2) = (
        SigningKey::from_ed25519_seed(&[1; 32]).expect("key"),
        SigningKey::from_ed25519_seed(&[2; 32]).expect("key"),
    );
    let mut keys = CustodianKeys::new();
    keys.register("C1", k1.public_key().clone(), Validity::unbounded())
        .expect("register");
    keys.register("C2", k2.public_key().clone(), Validity::unbounded())
        .expect("register");
    let mut chain = ChainOfCustody::new(Uuid::from_u128(11), "Disk".into());
    chain
        .add_signed_entry(entry("C1", 0, CustodyAction::Collected), &k1)
        .expect("sign");
    chain
        .add_signed_entry(
            entry(
                "C2",
                5,
                CustodyAction::Transferred {
                    from: "C1".into(),
                    to: "C2".into(),
                },
            ),
            &k2,
        )
        .expect("sign");
    chain
        .add_signed_entry(entry("C2", 9, CustodyAction::Sealed), &k2)
        .expect("sign");
    (chain, keys)
}

fn replace_char(text: &str, position: usize, replacement: char) -> Option<String> {
    let mut chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Some(replacement.to_string());
    }
    let i = position % chars.len();
    if chars[i] == replacement {
        return None;
    }
    chars[i] = replacement;
    Some(chars.into_iter().collect())
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(128))]

    #[test]
    fn mutated_signed_custody_chains_never_validate_with_keys(
        entry_index in 0usize..3,
        field in 0usize..6,
        position in 0usize..512,
        replacement in proptest::sample::select(vec!['0', 'a', 'Z', ':', '-', '_', ' ', '9']),
    ) {
        let (chain, keys) = signed_chain();
        proptest::prop_assert!(chain.validate_with(&keys, at()).is_ok());
        let mut mutated = chain.clone();
        let e = &mut mutated.entries[entry_index];
        let changed = match field {
            0 => e.signature.as_deref().and_then(|t| replace_char(t, position, replacement)).map(|t| e.signature = Some(t)),
            1 => replace_char(e.notes.as_deref().unwrap_or(""), position, replacement).map(|t| e.notes = Some(t)),
            2 => e.location.as_deref().and_then(|t| replace_char(t, position, replacement)).map(|t| e.location = Some(t)),
            3 => replace_char(&e.custodian.name, position, replacement).map(|t| e.custodian.name = t),
            4 => replace_char(&e.custodian.id, position, replacement).map(|t| e.custodian.id = t),
            _ => replace_char(&mutated.description, position, replacement).map(|t| mutated.description = t),
        };
        proptest::prop_assume!(changed.is_some());
        let _ = mutated.validate();
        let _ = mutated.generate_report();
        proptest::prop_assert!(mutated.validate_with(&keys, at()).is_err());
    }
}

//! Checks that accepted what they had to reject in 0.1.6: every test here
//! failed on that code.

use crate::format_validation::{ConsistencyChecker, FormatValidator, ValidationReport};
use crate::future_proof::agility::{
    AlgorithmDescriptor, AlgorithmKind, AlgorithmRegistry, AlgorithmStatus, CryptoSuite,
    SignatureScheme,
};
use crate::future_proof::archive::{
    ArchivalStrategy, PreservationArchive, PreservationArchiveImporter,
};
use crate::future_proof::hash_sig::{MerkleSigner, merkle_verify, seed_from_bytes};
use crate::{FormatImporter, LegalFormat};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

fn statutes() -> Vec<Statute> {
    vec![
        Statute::new("vote", "Voting", Effect::new(EffectType::Grant, "vote"))
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
    ]
}

fn signed_by(key: &[u8]) -> Result<PreservationArchive, Box<dyn Error>> {
    let mut archive = PreservationArchive::build(&statutes(), &ArchivalStrategy::standard())?;
    let mut signer = MerkleSigner::from_seed(seed_from_bytes(key), 1)?;
    archive.sign(&mut signer, 0, SignatureScheme::HashMerkleLamportSha256)?;
    Ok(archive)
}

fn planned(id: &str) -> AlgorithmDescriptor {
    AlgorithmDescriptor {
        id: id.to_string(),
        kind: AlgorithmKind::Signature,
        display_name: id.to_string(),
        classical_security_bits: 256,
        quantum_security_bits: 256,
        quantum_resistant: true,
        status: AlgorithmStatus::Planned,
        note: String::new(),
    }
}

#[test]
fn a_planned_algorithm_protects_nothing() {
    let mut registry = AlgorithmRegistry::with_defaults();
    registry.register(planned("fn-dsa-512"));
    assert!(!registry.is_quantum_resistant("fn-dsa-512"));
    let mut envelope = CryptoSuite::quantum_safe_v1().to_envelope();
    envelope.signature_scheme = Some("fn-dsa-512".to_string());
    assert!(!envelope.is_quantum_resistant(&registry));
    assert_eq!(envelope.weaknesses(&registry).len(), 1);
    assert!(registry.migration_target("fn-dsa-512").is_some());
}

#[test]
fn nothing_in_the_default_catalogue_is_only_planned() {
    let registry = AlgorithmRegistry::with_defaults();
    assert!(registry.planned().is_empty());
    assert!(SignatureScheme::MlDsa65.is_implemented());
    assert!(SignatureScheme::SlhDsaSha2128s.is_implemented());
}

#[test]
fn a_signature_does_not_vouch_for_its_own_key() -> TestResult {
    let mut forged = signed_by(b"publisher")?;
    forged.payload[0].title = "Changed by somebody else".to_string();
    let mut signer = MerkleSigner::from_seed(seed_from_bytes(b"somebody else"), 1)?;
    forged.sign(&mut signer, 0, SignatureScheme::HashMerkleLamportSha256)?;
    #[allow(deprecated)]
    let verified = forged.verify_signature();
    assert!(!matches!(verified, Ok(true)));
    // And an import does not pass over it in silence.
    let (_, report) = PreservationArchiveImporter::new().import(&forged.to_json()?)?;
    assert!(!report.is_lossless() && !report.warnings.is_empty());
    Ok(())
}

#[test]
fn an_archive_without_checksums_has_no_valid_fixity() -> TestResult {
    let mut archive = PreservationArchive::build(&statutes(), &ArchivalStrategy::standard())?;
    archive.fixity.clear();
    assert!(!archive.verify_fixity()?.is_valid());
    let (_, report) = PreservationArchiveImporter::new().import(&archive.to_json()?)?;
    assert!(!report.warnings.is_empty());
    Ok(())
}

#[test]
fn an_envelope_names_only_what_is_there() -> TestResult {
    let registry = AlgorithmRegistry::with_defaults();
    let strategy = ArchivalStrategy::maximum_security();
    let mut archive = PreservationArchive::build(&statutes(), &strategy)?;
    assert_eq!(archive.crypto.signature_scheme, None, "not signed yet");
    archive.crypto.signature_scheme = Some("hash-merkle-lamport-sha256".to_string());
    assert!(!archive.is_quantum_resistant(&registry));
    Ok(())
}

#[test]
fn a_changed_bag_is_refused() -> TestResult {
    let archive = PreservationArchive::build(&statutes(), &ArchivalStrategy::standard())?;
    let bag = archive.to_bagit_files()?;
    assert_eq!(PreservationArchive::from_bagit_files(&bag)?, archive);
    for name in ["data/statutes.json", "bag-info.txt", "manifest-sha-512.txt"] {
        let mut changed = bag.clone();
        let text = changed.get_mut(name).ok_or("file")?;
        *text = text.replacen('1', "2", 1);
        assert_ne!(changed, bag, "{name}");
        assert!(
            PreservationArchive::from_bagit_files(&changed).is_err(),
            "{name}"
        );
        changed.remove(name);
        assert!(
            PreservationArchive::from_bagit_files(&changed).is_err(),
            "without {name}"
        );
    }
    Ok(())
}

#[test]
fn an_impossible_tree_height_is_no_panic() -> TestResult {
    let archive = signed_by(b"k")?;
    let mut signature = archive.signature.ok_or("signed")?;
    for height in [32, 64, 255] {
        signature.public_key.height = height;
        signature.signature.height = height;
        let path = signature.signature.auth_path[0].clone();
        signature.signature.auth_path = vec![path; usize::from(height)];
        assert!(!merkle_verify(
            b"",
            &signature.signature,
            &signature.public_key
        ));
    }
    Ok(())
}

#[test]
fn an_endless_checksum_is_not_computed() -> TestResult {
    let archive = PreservationArchive::build(&statutes(), &ArchivalStrategy::maximum_security())?;
    let json = archive
        .to_json()?
        .replace("\"rounds\": 4", "\"rounds\": 200000000");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let done = PreservationArchiveImporter::new().import(&json);
        let _ = sender.send(done.map(|(_, report)| report.warnings.len()));
    });
    let done = receiver.recv_timeout(std::time::Duration::from_secs(20))?;
    assert!(done.map_or(true, |warnings| warnings > 0));
    Ok(())
}

fn validated(source: &str, format: LegalFormat) -> ValidationReport {
    FormatValidator::new().validate(source, format)
}

#[test]
fn xml_that_is_not_well_formed_fails() {
    for source in [
        "<akomaNtoso><act></akomaNtoso>",
        "<akomaNtoso></akomaNtoso><akomaNtoso></akomaNtoso>",
        "<akomaNtoso a=\"1\" a=\"2\"/>",
        "<akomaNtoso>&nope;</akomaNtoso>",
    ] {
        let report = validated(source, LegalFormat::AkomaNtoso);
        assert!(!report.is_valid(), "{source}");
        assert!(
            report.issues.iter().any(|i| i.code == "XML002"),
            "{source}: {report:?}"
        );
    }
    // Nor does another vocabulary pass.
    assert!(!validated("<recipe><step/></recipe>", LegalFormat::AkomaNtoso).is_valid());
    // Formats that were not looked at.
    for format in [LegalFormat::Bpmn, LegalFormat::Dmn, LegalFormat::RuleML] {
        assert!(!validated("<a><b></a>", format).is_valid(), "{format:?}");
    }
    assert!(!validated("{", LegalFormat::DocuSign).is_valid());
    assert!(!validated("no contract", LegalFormat::Catala).is_valid());
}

#[test]
fn a_statute_that_can_never_apply_is_found_in_the_source() {
    let source = |second: &str| {
        format!("RULE \"aid\" WHEN AGE >= 65 AND AGE {second} THEN Person MAY claim aid\n")
    };
    let good = validated(&source("< 80"), LegalFormat::L4);
    assert!(good.is_valid(), "{}", good.format());
    let bad = validated(&source("< 18"), LegalFormat::L4);
    assert!(!bad.is_valid(), "{}", bad.format());
}

#[test]
fn statutes_that_contradict_each_other_are_found_in_the_source() {
    let source = "RULE \"a\" WHEN AGE >= 18 THEN Person MUST file\n\
                  RULE \"b\" WHEN AGE >= 21 THEN Person SHANT file\n";
    let report = validated(source, LegalFormat::L4);
    assert!(!report.issues.is_empty(), "{}", report.format());
}

#[test]
fn consistency_is_more_than_equal_ids() {
    let mut other = statutes();
    other[0].preconditions = vec![Condition::age(ComparisonOp::GreaterOrEqual, 16)];
    let issues = ConsistencyChecker::new(statutes()).check_consistency(&other);
    assert!(!issues.is_empty());
}

use super::*;
use crate::future_proof::archive::{PreservationArchiveExporter, SCHEMA_V1};
use crate::future_proof::hash_sig::{MerkleSigner, seed_from_bytes};
use crate::future_proof::now_rfc3339;
use chrono::{NaiveDate, TimeZone, Utc};
use legalis_core::clock::FixedClock;
use legalis_core::{
    ComparisonOp, Condition, Effect, EffectType, StatuteException, TemporalValidity,
};
use legalis_crypto::kem::{KemAlgorithm, RecipientSecretKey};
use legalis_crypto::rand::DeterministicRng;
use legalis_crypto::sign::{SigningKey, Validity};
use proptest::prelude::*;
use std::error::Error;
use std::sync::LazyLock;
use std::time::{Duration, UNIX_EPOCH};

type TestResult = Result<(), Box<dyn Error>>;

/// Written by legalis-interop 0.1.6 from crates.io: `ArchivalStrategy::
/// maximum_security`, signed with leaf 1 of
/// `MerkleSigner::from_seed(seed_from_bytes(b"0.1.6 fixture"), 2)`; the
/// indentation was removed.
const ARCHIVE_V016: &str = include_str!("archive_v016.json");

/// The key 0.1.6 printed for that signer.
fn key_v016() -> MerklePublicKey {
    MerklePublicKey {
        root: "b6f0909f9375df76897f31c78686e18f565c336fe9295f209c981ecad26b1e51".to_string(),
        height: 2,
    }
}

fn key(algorithm: SignatureAlgorithm, seed: u8) -> Result<SigningKey, Box<dyn Error>> {
    let mut rng = DeterministicRng::from_seed([seed; 32]);
    Ok(SigningKey::generate_with(algorithm, &mut rng)?)
}

fn statutes() -> Vec<Statute> {
    vec![
        Statute::new("vote", "Voting", Effect::new(EffectType::Grant, "vote"))
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
    ]
}

fn archive() -> InteropResult<PreservationArchive> {
    PreservationArchive::build(&statutes(), &ArchivalStrategy::standard())
}

/// `document` with `change` made to the text of the archive in it.
fn altered(
    document: &SignedArchive,
    change: impl Fn(&mut PreservationArchive),
) -> InteropResult<SignedArchive> {
    let mut archive = document.unverified_archive()?;
    change(&mut archive);
    Ok(SignedArchive {
        archive: archive.to_json()?,
        ..document.clone()
    })
}

#[test]
fn every_scheme_signs_and_verifies() -> TestResult {
    let registry = AlgorithmRegistry::with_defaults();
    for algorithm in [
        SignatureAlgorithm::default(),
        SignatureAlgorithm::MlDsa65,
        SignatureAlgorithm::MlDsa87,
        // The slow one of the scheme enum; made once.
        SignatureAlgorithm::SlhDsaSha2_128s,
    ] {
        let key = key(algorithm, 1)?;
        let archive = archive()?;
        let text = SignedArchive::sign(&archive, &key)?.to_json()?;
        let signed = SignedArchive::from_json(&text)?;
        assert!(signed.is_quantum_resistant(&registry)?);
        let verified = signed.verify(key.public_key())?;
        assert_eq!(verified.signer(), key.key_id());
        assert_eq!(verified.algorithm(), algorithm);
        assert_eq!(verified.into_archive(), archive);
    }
    Ok(())
}

#[test]
fn what_the_signer_did_not_sign_is_refused() -> TestResult {
    let signer = key(SignatureAlgorithm::MlDsa65, 1)?;
    let other = key(SignatureAlgorithm::MlDsa65, 2)?;
    let signed = SignedArchive::sign(&archive()?, &signer)?;

    // The whole archive is covered, not only the statutes.
    let statute = altered(&signed, |a| a.payload[0].title.push('!'))?;
    let title = altered(&signed, |a| a.manifest.title.push('!'))?;
    let history = altered(&signed, |a| {
        a.migrations
            .push(crate::future_proof::archive::MigrationRecord {
                from_format: "x".into(),
                to_format: "y".into(),
                performed_at: now_rfc3339(),
                tool: String::new(),
                note: String::new(),
            });
    })?;
    let resigned = SignedArchive::sign(
        &statute.unverified_archive().map(|mut a| {
            a.fixity = archive_checksums(&a);
            a
        })?,
        &other,
    )?;
    for forged in [&statute, &title, &history, &resigned] {
        assert!(forged.verify(signer.public_key()).is_err());
    }
    // The same signature for another purpose is not one for an archive.
    let elsewhere = signer.sign("legalis/interop/other/v1", signed.archive.as_bytes())?;
    let elsewhere = SignedArchive {
        signature: base64_encode(&elsewhere.to_bytes()),
        ..signed.clone()
    };
    assert!(elsewhere.verify(signer.public_key()).is_err());
    assert!(signed.verify(signer.public_key()).is_ok());
    Ok(())
}

fn archive_checksums(
    archive: &PreservationArchive,
) -> Vec<crate::future_proof::checksum::Checksum> {
    let bytes = archive.canonical_payload_bytes().unwrap_or_default();
    let algorithms: Vec<_> = archive.fixity.iter().map(|c| c.algorithm).collect();
    crate::future_proof::checksum::compute_set(&algorithms, &bytes)
}

#[test]
fn classical_keys_and_damaged_archives_are_not_signed() -> TestResult {
    let classical = key(SignatureAlgorithm::Ed25519, 1)?;
    assert!(matches!(
        SignedArchive::sign(&archive()?, &classical),
        Err(InteropError::UnsupportedFeature(_))
    ));
    // Nor is a classical signature believed.
    let good = SignedArchive::sign(&archive()?, &key(SignatureAlgorithm::MlDsa65, 1)?)?;
    let signature = classical.sign(ARCHIVE_SIGNATURE_CONTEXT, good.archive.as_bytes())?;
    let weak = SignedArchive {
        signature: base64_encode(&signature.to_bytes()),
        ..good
    };
    assert!(weak.verify(classical.public_key()).is_err());

    let mut damaged = archive()?;
    damaged.payload[0].title.push('!');
    let pq = key(SignatureAlgorithm::MlDsa65, 1)?;
    assert!(SignedArchive::sign(&damaged, &pq).is_err());
    Ok(())
}

#[test]
fn the_importer_reads_trusted_signers_only() -> TestResult {
    let signer = key(SignatureAlgorithm::default(), 1)?;
    let end = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    let mut keys = TrustStore::new();
    let id = keys.insert(
        signer.public_key().clone(),
        Validity::unbounded().until(end),
    )?;
    let at = |seconds| -> Result<Arc<dyn Clock>, Box<dyn Error>> {
        let time = Utc.timestamp_opt(seconds, 0).single().ok_or("time")?;
        Ok(Arc::new(FixedClock::new(time)))
    };
    let trusting = |keys: &TrustStore, seconds| -> Result<_, Box<dyn Error>> {
        Ok(VerifyingArchiveImporter::new(keys.clone()).with_clock(at(seconds)?))
    };
    let (text, report) = SignedArchiveExporter::new(Arc::new(signer)).export(&statutes())?;
    assert!(report.is_lossless(), "{report:?}");

    let importer = trusting(&keys, 1_700_000_000)?;
    assert!(importer.validate(&text));
    let (read, report) = importer.import(&text)?;
    assert_eq!(read[0].preconditions, statutes()[0].preconditions);
    assert!(report.is_lossless());

    // Too late, revoked, unknown, unsigned.
    assert!(trusting(&keys, 1_800_000_000)?.import(&text).is_err());
    keys.revoke(&id, UNIX_EPOCH)?;
    assert!(trusting(&keys, 1_700_000_000)?.import(&text).is_err());
    assert!(trusting(&TrustStore::new(), 0)?.import(&text).is_err());
    assert!(importer.import(&archive()?.to_json()?).is_err());

    // The importer without keys reads it, and says what it did not check.
    let mut converter = crate::LegalConverter::new();
    let (read, report) = converter.auto_import(&text)?;
    assert_eq!(read.len(), 1);
    assert!(report.warnings[0].contains(&id.to_string()));
    Ok(())
}

#[test]
fn an_archive_of_0_1_6_is_read_and_verified() -> TestResult {
    let trusting = VerifyingArchiveImporter::new(TrustStore::new()).trust_merkle_key(key_v016());
    let (read, _) = trusting.import(ARCHIVE_V016)?;
    assert_eq!(read[0].id, "voting-rights");
    assert_eq!(read[0].effect.parameters.len(), 3);

    let archive = PreservationArchive::from_json(ARCHIVE_V016)?;
    assert!(archive.verify_fixity()?.is_valid());
    assert!(archive.is_quantum_resistant(&AlgorithmRegistry::with_defaults()));
    assert_eq!(
        PreservationArchive::from_bagit_files(&archive.to_bagit_files()?)?,
        archive
    );

    // The same statutes with another vote, signed by somebody else.
    let mut forged = archive.clone();
    forged.payload[0].conditions = vec!["age >= 8".to_string()];
    forged.fixity = archive_checksums(&forged);
    let mut somebody = MerkleSigner::from_seed(seed_from_bytes(b"somebody"), 2)?;
    forged.sign(&mut somebody, 1, SignatureScheme::HashMerkleLamportSha256)?;
    assert!(forged.verify_signature_consistency()?);
    assert!(!forged.verify_signature_with(&key_v016())?);
    assert!(trusting.import(&forged.to_json()?).is_err());
    // Claiming the trusted key does not help.
    if let Some(signature) = &mut forged.signature {
        signature.public_key = key_v016();
    }
    assert!(!forged.verify_signature_with(&key_v016())?);
    Ok(())
}

#[test]
fn weak_protection_is_replaced_and_not_only_renamed() -> TestResult {
    let registry = AlgorithmRegistry::with_defaults();
    let old = PreservationArchive::from_json(ARCHIVE_V016)?;
    let strategy = ArchivalStrategy::standard();
    let new = old.reprotected(&strategy)?;
    assert_eq!(new.payload, old.payload);
    assert!(new.verify_fixity()?.is_valid() && new.signature.is_none());
    assert_eq!(new.fixity.len(), 2);
    assert_eq!(new.crypto.digest_algorithm, "sha-512");
    assert_eq!(new.crypto.envelope_version, 2);
    assert!(new.crypto.notes[0].contains("removed"), "{:?}", new.crypto);
    assert!(new.is_quantum_resistant(&registry));

    let mut damaged = old;
    damaged.payload[0].title.push('!');
    assert!(damaged.reprotected(&strategy).is_err());
    Ok(())
}

#[test]
fn only_the_recipient_reads_an_encrypted_archive() -> TestResult {
    let signer = key(SignatureAlgorithm::MlDsa65, 1)?;
    let signed = SignedArchive::sign(&archive()?, &signer)?;
    for algorithm in [KemAlgorithm::MlKem768, KemAlgorithm::default()] {
        let recipient = RecipientSecretKey::generate(algorithm)?;
        let sealed = signed.seal_to(recipient.public_key())?;
        assert!(!sealed.windows(6).any(|w| w == b"Voting"));
        let opened = SignedArchive::open_sealed(&recipient, &sealed)?;
        assert_eq!(
            opened.verify(signer.public_key())?.archive(),
            &archive_of(&signed)?
        );

        let other = RecipientSecretKey::generate(algorithm)?;
        assert!(SignedArchive::open_sealed(&other, &sealed).is_err());
        let mut changed = sealed.clone();
        if let Some(last) = changed.last_mut() {
            *last ^= 1;
        }
        assert!(SignedArchive::open_sealed(&recipient, &changed).is_err());
    }
    let classical = RecipientSecretKey::generate(KemAlgorithm::X25519)?;
    assert!(signed.seal_to(classical.public_key()).is_err());
    Ok(())
}

fn archive_of(signed: &SignedArchive) -> InteropResult<PreservationArchive> {
    signed.unverified_archive()
}

#[test]
fn a_strategy_and_a_key_that_disagree_are_an_error() -> TestResult {
    let signer: Arc<dyn Signer> = Arc::new(key(SignatureAlgorithm::MlDsa65, 1)?);
    let export = |scheme| {
        let strategy = ArchivalStrategy {
            signature_scheme: Some(scheme),
            ..ArchivalStrategy::standard()
        };
        SignedArchiveExporter::new(signer.clone())
            .with_strategy(strategy)
            .export(&statutes())
    };
    assert!(export(SignatureScheme::MlDsa65).is_ok());
    assert!(export(SignatureScheme::SlhDsaSha2128s).is_err());
    assert!(export(SignatureScheme::HashMerkleLamportSha256).is_err());
    Ok(())
}

/// Everything a statute can hold, and numbers that JSON readers get wrong.
fn whole_statute() -> Result<Statute, Box<dyn Error>> {
    let condition = |key: &str| Box::new(Condition::has_attribute(key));
    let at = |seconds| Utc.timestamp_opt(seconds, 123_456_789).single();
    let mut statute = Statute::new("aid-1", "Aid", Effect::new(EffectType::Grant, "aid"))
        .with_version(3)
        .with_jurisdiction("JP")
        .with_discretion("hardship is for the officer to judge")
        .with_applies_to("Citizen")
        .with_derives_from("aid-0")
        .with_temporal_validity(TemporalValidity {
            effective_date: NaiveDate::from_ymd_opt(2026, 1, 10),
            expiry_date: NaiveDate::from_ymd_opt(2030, 12, 31),
            enacted_at: at(1_700_000_000),
            amended_at: at(1_750_000_000),
        });
    for n in 0..20 {
        let (key, value) = (format!("key-{n}"), n.to_string());
        statute.effect.parameters.insert(key, value);
    }
    statute.preconditions = vec![
        Condition::Or(
            Box::new(Condition::age(ComparisonOp::LessThan, 18)),
            Box::new(Condition::And(
                condition("disabled"),
                Box::new(Condition::Not(condition("employed"))),
            )),
        ),
        Condition::income(ComparisonOp::LessThan, u64::MAX),
        Condition::income(ComparisonOp::LessThan, 9_007_199_254_740_993),
        Condition::Composite {
            conditions: vec![(0.1 + 0.2, condition("a")), (1.0, condition("b"))],
            threshold: 1e-7,
        },
        Condition::custom("a \"judge\" agrees \\ é"),
    ];
    statute.exceptions.push(StatuteException::new(
        "e1",
        "convicted persons",
        Condition::Not(condition("rehabilitated")),
    ));
    Ok(statute)
}

fn exporters() -> Result<[Box<dyn FormatExporter>; 2], Box<dyn Error>> {
    let signer = key(SignatureAlgorithm::MlDsa65, 1)?;
    Ok([
        Box::new(SignedArchiveExporter::new(Arc::new(signer))),
        Box::new(PreservationArchiveExporter::new()),
    ])
}

#[test]
fn an_archive_holds_statutes_whole() -> TestResult {
    let mut statute = whole_statute()?;
    // A text condition that is one, beside a text that looks like a rendered
    // compound condition: nothing of them is lost.
    statute.title = "expr (a) OR (b)".to_string();
    statute.preconditions.push(Condition::custom("(a) OR (b)"));
    for exporter in exporters()? {
        assert_eq!(exporter.can_represent(&statute), Vec::<String>::new());
        let (text, report) = exporter.export(std::slice::from_ref(&statute))?;
        assert!(report.is_lossless(), "{report:?}");
        let mut converter = crate::LegalConverter::new();
        let (read, report) = converter.auto_import(&text)?;
        assert_eq!(report.unsupported_features, Vec::<String>::new());
        assert_eq!(read.len(), 1);
        assert_eq!(
            serde_json::to_value(&read[0])?,
            serde_json::to_value(&statute)?
        );
    }
    // The same statutes give the same bytes, which one-time keys rely on.
    let bytes = || -> Result<_, Box<dyn Error>> {
        let archive =
            PreservationArchive::build(&[whole_statute()?], &ArchivalStrategy::standard())?;
        Ok(archive.canonical_payload_bytes()?)
    };
    assert_eq!(bytes()?, bytes()?);
    let archive = PreservationArchive::build(&[statute], &ArchivalStrategy::standard())?;
    let read = PreservationArchive::from_bagit_files(&archive.to_bagit_files()?)?;
    assert_eq!(read, archive);
    Ok(())
}

#[test]
fn an_archive_that_could_not_be_read_is_not_written() -> TestResult {
    let nested = |levels: usize| {
        let mut statute = statutes().remove(0);
        let mut condition = Condition::has_attribute("a");
        for _ in 0..levels {
            condition = Condition::has_attribute("b").and(condition);
        }
        statute.preconditions = vec![condition.clone()];
        let exception = StatuteException::new("e", "", condition);
        statute.exceptions = vec![exception];
        statute
    };
    let number = |value: f64| {
        let mut statute = statutes().remove(0);
        statute.preconditions = vec![Condition::Calculation {
            formula: "x".into(),
            operator: ComparisonOp::GreaterThan,
            value,
        }];
        statute
    };
    for exporter in exporters()? {
        let deepest = nested(legalis_core::MAX_CONDITION_DEPTH);
        let own = std::slice::from_ref(&deepest);
        let archive = PreservationArchive::build(own, &ArchivalStrategy::standard())?;
        let read = PreservationArchive::from_bagit_files(&archive.to_bagit_files()?)?;
        assert_eq!(read, archive);
        let (text, report) = exporter.export(own)?;
        assert!(report.is_lossless());
        let (read, _) = crate::LegalConverter::new().auto_import(&text)?;
        assert_eq!(read[0].preconditions, deepest.preconditions);
        assert_eq!(read[0].exceptions, deepest.exceptions);
        for bad in [
            nested(legalis_core::MAX_CONDITION_DEPTH + 1),
            number(f64::NAN),
            number(f64::INFINITY),
        ] {
            assert!(!exporter.can_represent(&bad).is_empty());
            assert!(exporter.export(&[bad]).is_err());
        }
    }
    Ok(())
}

#[test]
fn a_schema_and_a_payload_of_different_versions_are_refused() -> TestResult {
    let new = archive()?.to_json()?;
    let (v1, v2) = (
        "legalis.preservation-archive/v1",
        "legalis.preservation-archive/v2",
    );
    assert!(new.contains(v2) && ARCHIVE_V016.contains(v1));
    assert!(PreservationArchive::from_json(&new).is_ok());
    for changed in [
        new.replace(v2, v1),
        ARCHIVE_V016.replace(v1, v2),
        // Conditions twice, as data and as text.
        new.replacen(
            "\"exact\": {",
            "\"conditions\": [\"age >= 18\"], \"exact\": {",
            1,
        ),
        new.replace(v2, "legalis.preservation-archive/v3"),
    ] {
        assert_ne!(changed, new);
        assert!(PreservationArchive::from_json(&changed).is_err());
    }
    Ok(())
}

/// The JSON reader itself has no limit of depth here.
#[test]
fn endless_nesting_is_an_error_and_no_stack_overflow() -> TestResult {
    const LEVELS: usize = 100_000;
    let text = serde_json::to_string(&archive()?)?;
    let array = format!("{}{}", "[".repeat(LEVELS), "]".repeat(LEVELS));
    let object = format!("{}0{}", "{\"a\":".repeat(LEVELS), "}".repeat(LEVELS));
    let not = format!("{}0{}", "{\"Not\":".repeat(LEVELS), "}".repeat(LEVELS));
    let and = format!("{}0{}", "{\"And\":[".repeat(LEVELS), "]}".repeat(LEVELS));
    for deep in [&array, &object, &not, &and] {
        for (at, new) in [
            ("{\"schema\":", format!("{{\"new\":{deep},\"schema\":")),
            ("\"payload\":[{", format!("\"payload\":[{{\"new\":{deep},")),
        ] {
            assert!(text.contains(at), "{at}");
            // Members that are not known are skipped, however deep.
            let read = PreservationArchive::from_json(&text.replacen(at, &new, 1))?;
            assert!(read.verify_fixity()?.is_valid());
        }
        for (at, new) in [
            ("\"preconditions\":[", format!("\"preconditions\":[{deep},")),
            ("\"exact\":{", format!("\"exact\":{{\"new\":{deep},")),
            ("\"payload\":[", format!("\"payload\":[{deep},")),
        ] {
            assert!(text.contains(at), "{at}");
            let changed = text.replacen(at, &new, 1);
            assert!(PreservationArchive::from_json(&changed).is_err());
            let imported = crate::LegalConverter::new().auto_import(&changed);
            let format = imported.map(|(_, report)| report.source_format);
            assert!(format.is_err(), "{at} read as {format:?}");
        }
    }
    Ok(())
}

#[test]
fn exceptions_are_protected_too() -> TestResult {
    let signer = key(SignatureAlgorithm::MlDsa65, 1)?;
    let mut merkle = MerkleSigner::from_seed(seed_from_bytes(b"whole"), 1)?;
    let mut archive =
        PreservationArchive::build(&[whole_statute()?], &ArchivalStrategy::standard())?;
    archive.sign(&mut merkle, 0, SignatureScheme::HashMerkleLamportSha256)?;
    let signed = SignedArchive::sign(&archive, &signer)?;
    let without = |archive: &mut PreservationArchive| {
        if let Some(exact) = &mut archive.payload[0].exact {
            exact.exceptions.clear();
        }
    };
    assert!(
        altered(&signed, without)?
            .verify(signer.public_key())
            .is_err()
    );
    without(&mut archive);
    assert!(!archive.verify_fixity()?.is_valid());
    assert!(!archive.verify_signature_with(&merkle.public_key())?);
    // Nor do they go with the member that holds them.
    archive.payload[0].exact = None;
    archive.schema = SCHEMA_V1.to_string();
    let read = PreservationArchive::from_json(&archive.to_json()?)?;
    assert!(!read.verify_fixity()?.is_valid());
    assert!(!read.verify_signature_with(&merkle.public_key())?);
    Ok(())
}

/// The canonical bytes are RFC 8785 where that has a form for the numbers.
#[test]
fn the_canonical_payload_is_canonical_json() -> TestResult {
    let mut statute = whole_statute()?;
    let canonical = |statute: &Statute| -> InteropResult<Vec<u8>> {
        let own = std::slice::from_ref(statute);
        PreservationArchive::build(own, &ArchivalStrategy::standard())?.canonical_payload_bytes()
    };
    let text = String::from_utf8(canonical(&statute)?)?;
    assert!(text.contains(&u64::MAX.to_string()) && text.contains("9007199254740993"));
    statute.preconditions.remove(2);
    statute.preconditions.remove(1);
    // Sorted as UTF-16, not as UTF-8.
    for name in ["\u{FB33}", "\u{1F600}"] {
        let parameters = &mut statute.effect.parameters;
        parameters.insert(name.to_string(), "\u{7f}\u{1}".to_string());
    }
    let text = String::from_utf8(canonical(&statute)?)?;
    assert_eq!(legalis_crypto::canonical::canonicalize_str(&text)?, text);
    Ok(())
}

#[test]
fn the_text_conditions_of_an_old_archive_are_named() -> TestResult {
    let mut archive = PreservationArchive::from_json(ARCHIVE_V016)?;
    let either = Condition::Or(
        Box::new(Condition::age(ComparisonOp::LessThan, 18)),
        Box::new(Condition::has_attribute("disabled")),
    );
    archive.payload[0].conditions = vec![crate::formats_nextgen::render_condition(&either)];
    archive.fixity = archive_checksums(&archive);
    archive.signature = None;
    let (_, report) = crate::LegalConverter::new().auto_import(&archive.to_json()?)?;
    assert!(!report.unsupported_features.is_empty());
    assert!(report.warnings.is_empty(), "{report:?}");
    Ok(())
}

static DOCUMENT: LazyLock<(String, Option<SigningKey>)> = LazyLock::new(|| {
    let key = key(SignatureAlgorithm::MlDsa65, 3).ok();
    let text = key.as_ref().and_then(|key| {
        let signed = SignedArchive::sign(&archive().ok()?, key).ok()?;
        signed.to_json().ok()
    });
    (text.unwrap_or_default(), key)
});

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 400,
        failure_persistence: None,
        rng_seed: proptest::test_runner::RngSeed::Fixed(11),
        ..ProptestConfig::default()
    })]

    /// A changed document is an error, or the very archive that was signed.
    #[test]
    fn a_changed_document_never_verifies_as_another_archive(
        at in any::<prop::sample::Index>(),
        length in 0usize..8,
        piece in prop_oneof![Just(String::new()), Just("\\\"".to_string()), "\\PC{0,4}"],
    ) {
        let (source, key) = &*DOCUMENT;
        let key = key.as_ref().ok_or(TestCaseError::fail("key"))?;
        let original = SignedArchive::from_json(source)
            .and_then(|s| s.verify(key.public_key()))
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        let mut text: Vec<char> = source.chars().collect();
        // Half of the changes near the beginning; most of the text is base64.
        let at = if length % 2 == 0 { at.index(text.len()) } else { at.index(1500) };
        let end = (at + length).min(text.len());
        text.splice(at..end, piece.chars());
        let text: String = text.into_iter().collect();
        if let Ok(read) = SignedArchive::from_json(&text).and_then(|s| s.verify(key.public_key())) {
            prop_assert_eq!(read, original);
        }
        let _ = PreservationArchiveImporter::new().import(&text);
    }

    #[test]
    fn a_changed_bag_never_panics_or_becomes_another_archive(
        file in any::<prop::sample::Index>(),
        at in any::<prop::sample::Index>(),
        length in 0usize..8,
        piece in "\\PC{0,4}",
    ) {
        static BAG: LazyLock<Option<(PreservationArchive, std::collections::BTreeMap<String, String>)>> =
            LazyLock::new(|| {
                let archive = PreservationArchive::from_json(ARCHIVE_V016).ok()?;
                let files = archive.to_bagit_files().ok()?;
                Some((archive, files))
            });
        let (archive, bag) = BAG.as_ref().ok_or(TestCaseError::fail("bag"))?;
        let mut bag = bag.clone();
        let names: Vec<String> = bag.keys().cloned().collect();
        if let Some(content) = bag.get_mut(file.get(&names)) {
            let mut text: Vec<char> = content.chars().collect();
            let at = at.index(text.len());
            let end = (at + length).min(text.len());
            text.splice(at..end, piece.chars());
            *content = text.into_iter().collect();
        }
        if let Ok(read) = PreservationArchive::from_bagit_files(&bag) {
            prop_assert_eq!(&read, archive);
        }
    }
}

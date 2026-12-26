//! Probes of the pretences closed by the hardening of the reporting formats,
//! the equivalence check, the REST handler and the Stipula importer.

use crate::rest_api::{ConversionOptions, ConvertRequest, RestApiService};
use crate::validation::Validator;
use crate::{FormatExporter, FormatImporter, InteropError, LegalFormat};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

fn statute(preconditions: Vec<Condition>) -> Statute {
    let mut statute = Statute::new("s", "T", Effect::new(EffectType::Obligation, "do"));
    statute.preconditions = preconditions;
    statute
}

fn and(a: Condition, b: Condition) -> Condition {
    Condition::And(Box::new(a), Box::new(b))
}

#[test]
fn equivalence_sees_through_order_negation_and_integer_bounds() {
    let validator = Validator::new();
    let a = Condition::has_attribute("a");
    let b = Condition::has_attribute("b");
    let same =
        |x: Condition, y: Condition| validator.are_equivalent(&statute(vec![x]), &statute(vec![y]));
    assert!(same(and(a.clone(), b.clone()), and(b.clone(), a.clone())));
    let not_not = Condition::Not(Box::new(Condition::Not(Box::new(a.clone()))));
    assert!(same(not_not, a.clone()));
    assert!(same(
        Condition::age(ComparisonOp::GreaterOrEqual, 18),
        Condition::age(ComparisonOp::GreaterThan, 17),
    ));
    assert!(!same(a.clone(), b));
    let mut described = statute(vec![a.clone()]);
    described.effect.description = "something else".to_string();
    assert!(!validator.are_equivalent(&statute(vec![a]), &described));
}

fn refused(exporter: &dyn FormatExporter, statute: Statute) -> InteropError {
    match exporter.export(&[statute]) {
        Ok((output, _)) => panic!("exported with invented data: {output}"),
        Err(error) => error,
    }
}

#[test]
fn a_report_without_its_metadata_is_refused() {
    let mut bare = statute(Vec::new());
    for (name, value) in [("capital_type", "CET1"), ("minimum_ratio", "4.5")] {
        bare.effect
            .parameters
            .insert(name.to_string(), value.to_string());
    }
    let exporters: [Box<dyn FormatExporter>; 5] = [
        Box::new(crate::basel3::Basel3Exporter::new()),
        Box::new(crate::regml::RegMLExporter::new()),
        Box::new(crate::finreg::FinRegExporter::new()),
        Box::new(crate::sap_legal::SapLegalExporter::new()),
        Box::new(crate::docusign::DocuSignExporter::new()),
    ];
    for exporter in &exporters {
        let error = refused(exporter.as_ref(), bare.clone());
        assert!(
            error.missing_field_name().is_some(),
            "{:?}: {error}",
            exporter.format()
        );
    }
}

#[test]
fn an_identifier_with_wrong_check_digits_is_refused() {
    let mut full = statute(Vec::new()).with_jurisdiction("EU");
    for (name, value) in [
        ("report_id", "R"),
        ("bank_lei", "5493001KJTIIGC8Y1R13"),
        ("reporting_date", "2026-03-31"),
        ("supervisor", "ECB"),
        ("capital_type", "CET1"),
        ("minimum_ratio", "4.5"),
    ] {
        full.effect
            .parameters
            .insert(name.to_string(), value.to_string());
    }
    let error = refused(&crate::basel3::Basel3Exporter::new(), full);
    assert!(error.to_string().contains("ISO 17442"), "{error}");
}

#[test]
fn a_request_gets_an_id_and_skips_the_cache_unless_asked() {
    let mut service = RestApiService::with_cache(8);
    let request = |cache_enabled| ConvertRequest {
        source: "declaration scope Test:\n".to_string(),
        source_format: LegalFormat::Catala,
        target_format: LegalFormat::L4,
        options: ConversionOptions {
            cache_enabled,
            ..ConversionOptions::default()
        },
    };
    let entries = |service: &RestApiService| service.cache_stats().map(|s| s.entries);
    let first = service.handle_convert(request(false)).expect("converts");
    assert_eq!(entries(&service), Some(0));
    let second = service.handle_convert(request(true)).expect("converts");
    assert!(entries(&service).is_some_and(|n| n > 0));
    let ids = [first.conversion_id, second.conversion_id];
    let ids: Vec<uuid::Uuid> = ids
        .into_iter()
        .map(|id| uuid::Uuid::parse_str(&id.expect("an id")).expect("a UUID"))
        .collect();
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn asset_declarations_are_not_transfers() {
    let source = "agreement Deposit(A, B) {\n  asset money : Coin\n  asset key : Token\n}\n";
    let importer = crate::stipula::StipulaImporter::new();
    let (_, report) = importer.import(source).expect("imports");
    assert!(
        !report.warnings.iter().any(|w| w.contains("transfer(s)")),
        "{:?}",
        report.warnings
    );
}

#[cfg(feature = "batch")]
#[test]
fn a_batch_goes_on_after_a_file_that_fails() {
    use crate::batch::{BatchConfig, BatchProcessor};
    let dir = tempfile::tempdir().expect("temp dir");
    let input = dir.path().join("in");
    std::fs::create_dir_all(&input).expect("input dir");
    // Not UTF-8, so that reading it is an error.
    std::fs::write(input.join("a.catala_en"), [0xff_u8, 0xfe]).expect("write");
    std::fs::write(input.join("b.catala_en"), "declaration scope Test:\n").expect("write");
    let mut config = BatchConfig::new(&input, dir.path().join("out"))
        .with_source_format(LegalFormat::Catala)
        .with_target_format(LegalFormat::L4);
    config.max_parallel = 1;
    let result = BatchProcessor::new(config).process().expect("a result");
    assert_eq!((result.failed, result.successful), (1, 1), "{result:?}");
}

#[cfg(feature = "batch")]
#[test]
fn a_parallel_batch_records_its_progress() {
    use crate::batch::{BatchCheckpoint, BatchConfig, BatchProcessor};
    let dir = tempfile::tempdir().expect("temp dir");
    let input = dir.path().join("in");
    std::fs::create_dir_all(&input).expect("input dir");
    std::fs::write(input.join("a.catala_en"), [0xff_u8, 0xfe]).expect("write");
    std::fs::write(input.join("b.catala_en"), "declaration scope Test:\n").expect("write");
    let checkpoint = dir.path().join("checkpoint.yaml");
    let config = BatchConfig::new(&input, dir.path().join("out"))
        .with_source_format(LegalFormat::Catala)
        .with_target_format(LegalFormat::L4)
        .with_max_parallel(2)
        .with_checkpoints(&checkpoint);
    BatchProcessor::new(config).process().expect("a result");
    let saved = BatchCheckpoint::load(&checkpoint).expect("saved");
    assert_eq!(saved.completed_files, [input.join("b.catala_en")]);
    assert_eq!(saved.failed_files.len(), 1);
}

#[test]
fn handlers_of_an_agreement_are_alternatives() {
    let source = "agreement A(X) {\n  when age >= 18 {\n  }\n  when ??? {\n  }\n}\n";
    let importer = crate::stipula::StipulaImporter::new();
    let (statutes, report) = importer.import(source).expect("imports");
    // The party, and then either clause; none is dropped.
    let last = statutes[0].preconditions.last().expect("a condition");
    assert!(matches!(last, Condition::Or(..)), "{last:?}");
    assert!(report.warnings.iter().any(|w| w.contains("alternatives")));
}

#[test]
fn a_service_without_a_cache_gets_one_when_asked() {
    let mut service = RestApiService::new();
    let request = ConvertRequest {
        source: "declaration scope Test:\n".to_string(),
        source_format: LegalFormat::Catala,
        target_format: LegalFormat::L4,
        options: ConversionOptions {
            cache_enabled: true,
            ..ConversionOptions::default()
        },
    };
    service.handle_convert(request).expect("converts");
    assert!(service.cache_stats().is_some_and(|s| s.entries > 0));
}

use super::*;
use legalis_core::{ComparisonOp, Condition, Effect};

#[test]
fn test_deontic_modality() {
    assert_eq!(
        DeonticModality::from_l4("MUST"),
        Some(DeonticModality::Must)
    );
    assert_eq!(DeonticModality::from_l4("MAY"), Some(DeonticModality::May));
    assert_eq!(
        DeonticModality::from_l4("SHANT"),
        Some(DeonticModality::Shant)
    );
    assert_eq!(DeonticModality::from_l4("invalid"), None);
}

#[test]
fn test_l4_importer_validate() {
    let importer = L4Importer::new();
    assert!(importer.validate("RULE Test WHEN age >= 18 THEN Person MUST vote"));
    assert!(importer.validate("GIVEN something Party MAY do action"));
    assert!(!importer.validate("declaration scope Test:"));
}

#[test]
fn test_l4_importer_parse() {
    let importer = L4Importer::new();
    let source = "RULE AdultRights WHEN age >= 18 THEN Citizen MUST have_capacity";

    let (statutes, report) = importer.import(source).unwrap();
    assert_eq!(statutes.len(), 1);
    assert_eq!(report.statutes_converted, 1);
}

#[test]
fn test_l4_exporter_basic() {
    let exporter = L4Exporter::new();
    let statute = Statute::new(
        "voting-rights",
        "Voting Rights",
        Effect::new(EffectType::Grant, "vote"),
    )
    .with_precondition(Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: 18,
    });

    let (output, report) = exporter.export(&[statute]).unwrap();

    assert!(output.contains("RULE VotingRights"));
    assert!(output.contains("age >= 18"));
    assert!(output.contains("MAY vote"));
    assert_eq!(report.statutes_converted, 1);
}

#[test]
fn test_l4_with_and_conditions() {
    let exporter = L4Exporter::new();
    let statute = Statute::new(
        "test-rule",
        "Test Rule",
        Effect::new(EffectType::Obligation, "comply"),
    )
    .with_precondition(Condition::And(
        Box::new(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        }),
        Box::new(Condition::ResidencyDuration {
            operator: ComparisonOp::GreaterOrEqual,
            months: 12,
        }),
    ));

    let (output, report) = exporter.export(&[statute]).unwrap();

    assert!(output.contains("AND"));
    assert!(output.contains("MUST"));
    assert_eq!(report.statutes_converted, 1);
}

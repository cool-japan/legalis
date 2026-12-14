//! Behaviour of PDF export with and without the `pdf` cargo feature.

use legalis_audit::{Actor, AuditRecord, AuditTrail, DecisionContext, DecisionResult, EventType};
use std::collections::HashMap;
use uuid::Uuid;

fn trail_with_record() -> AuditTrail {
    let mut trail = AuditTrail::new();
    let record = AuditRecord::new(
        EventType::AutomaticDecision,
        Actor::System {
            component: "pdf-test".to_string(),
        },
        "statute-1".to_string(),
        Uuid::new_v4(),
        DecisionContext::default(),
        DecisionResult::Deterministic {
            effect_applied: "granted".to_string(),
            parameters: HashMap::new(),
        },
        None,
    );
    trail.record(record).expect("append");
    trail
}

#[cfg(not(feature = "pdf"))]
#[test]
fn export_pdf_without_feature_returns_typed_error_naming_feature() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("report.pdf");
    use legalis_audit::AuditError;
    let err = trail_with_record()
        .export_pdf(&path, "Report")
        .expect_err("must fail without the pdf feature");
    match err {
        AuditError::ExportError(msg) => assert!(msg.contains("`pdf`"), "{msg}"),
        other => panic!("unexpected error: {other:?}"),
    }
    assert!(!path.exists());
}

#[cfg(feature = "pdf")]
#[test]
fn export_pdf_with_feature_writes_a_pdf() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("report.pdf");
    trail_with_record()
        .export_pdf(&path, "Report")
        .expect("pdf export");
    let bytes = std::fs::read(&path).expect("read");
    assert!(bytes.starts_with(b"%PDF-"));
}

#[test]
fn export_excel_writes_a_zip_package() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("report.xlsx");
    trail_with_record().export_excel(&path).expect("excel");
    let bytes = std::fs::read(&path).expect("read");
    assert!(bytes.starts_with(b"PK"));
}

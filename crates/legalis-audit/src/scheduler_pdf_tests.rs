//! The PDF branch of [`crate::scheduler::ReportScheduler::generate_report`],
//! with and without the `pdf` cargo feature.

use crate::scheduler::{ReportFormat, ReportScheduler, ScheduleFrequency, ScheduledReportConfig};
use crate::{Actor, AuditRecord, AuditTrail, DecisionContext, DecisionResult, EventType};
use chrono::{Duration, Utc};
use std::collections::HashMap;
use uuid::Uuid;

fn trail_with_records() -> AuditTrail {
    let mut trail = AuditTrail::new();
    for i in 0..3 {
        let record = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            format!("statute-{i}"),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: HashMap::new(),
            },
            None,
        );
        if let Err(e) = trail.record(record) {
            panic!("record: {e}");
        }
    }
    trail
}

fn due_pdf_schedule(dir: &std::path::Path) -> (ReportScheduler, Uuid) {
    let mut scheduler = ReportScheduler::new();
    let mut config = ScheduledReportConfig::new(
        "pdf_report".to_string(),
        ScheduleFrequency::Daily { hour: 9 },
        ReportFormat::Pdf,
        dir.to_path_buf(),
    );
    config.next_run = Utc::now() - Duration::seconds(1);
    let id = config.id;
    scheduler.add_schedule(config);
    (scheduler, id)
}

fn temp_dir() -> tempfile::TempDir {
    match tempfile::Builder::new()
        .prefix("legalis-audit-scheduler-pdf-")
        .tempdir_in(std::env::temp_dir())
    {
        Ok(d) => d,
        Err(e) => panic!("tempdir: {e}"),
    }
}

fn files_in(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    match std::fs::read_dir(dir) {
        Ok(entries) => entries.filter_map(|e| e.ok().map(|e| e.path())).collect(),
        Err(_) => Vec::new(),
    }
}

#[cfg(not(feature = "pdf"))]
#[test]
fn pdf_schedule_without_the_feature_is_a_typed_error() {
    let dir = temp_dir();
    let out = dir.path().join("reports");
    let (mut scheduler, id) = due_pdf_schedule(&out);
    let trail = trail_with_records();

    match scheduler.generate_report(id, &trail) {
        Ok(path) => panic!("expected an error, got {}", path.display()),
        Err(crate::AuditError::ExportError(message)) => {
            assert!(message.contains("`pdf`"), "{message}");
            assert!(message.contains("feature"), "{message}");
        }
        Err(other) => panic!("expected ExportError, got {other:?}"),
    }
    assert!(files_in(&out).is_empty(), "no report file may be written");
    let schedule = match scheduler.get_schedule(id) {
        Some(s) => s,
        None => panic!("schedule vanished"),
    };
    assert!(schedule.last_run.is_none(), "a failed run is not completed");
    assert!(schedule.is_due(), "the schedule stays due after a failure");

    // The trail-level entry point reports the same error.
    match trail.export_pdf(dir.path().join("direct.pdf"), "t") {
        Err(crate::AuditError::ExportError(message)) => {
            assert!(message.contains("`pdf`"), "{message}")
        }
        other => panic!("expected ExportError, got {other:?}"),
    }
    assert!(!dir.path().join("direct.pdf").exists());
}

#[cfg(feature = "pdf")]
#[test]
fn pdf_schedule_with_the_feature_writes_a_pdf() {
    let dir = temp_dir();
    let out = dir.path().join("reports");
    let (mut scheduler, id) = due_pdf_schedule(&out);
    let trail = trail_with_records();

    let path = match scheduler.generate_report(id, &trail) {
        Ok(path) => path,
        Err(e) => panic!("generate_report: {e}"),
    };
    assert_eq!(path.extension().and_then(|e| e.to_str()), Some("pdf"));
    assert_eq!(path.parent(), Some(out.as_path()));
    assert_eq!(files_in(&out), vec![path.clone()]);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => panic!("read {}: {e}", path.display()),
    };
    assert!(bytes.starts_with(b"%PDF-"), "not a PDF header");
    let tail = &bytes[bytes.len().saturating_sub(1024)..];
    assert!(
        tail.windows(5).any(|w| w == b"%%EOF"),
        "PDF trailer missing"
    );
    let schedule = match scheduler.get_schedule(id) {
        Some(s) => s,
        None => panic!("schedule vanished"),
    };
    assert!(schedule.last_run.is_some());
    assert!(!schedule.is_due());
}

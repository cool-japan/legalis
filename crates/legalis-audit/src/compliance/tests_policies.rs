//! Tests of the policy-driven HIPAA, SOX and ISO 27001 reports.

use super::*;
use crate::{Actor, DecisionContext, DecisionResult, EventType};
use chrono::TimeZone;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0)
        .single()
        .unwrap_or_default()
}

/// A record `days_ago` days before [`at`] with the given actor, statute and
/// metadata (hash not yet linked: see [`chain`]).
fn rec(actor: Actor, statute: &str, days_ago: i64, metadata: &[(&str, &str)]) -> AuditRecord {
    let mut context = DecisionContext::default();
    for (k, v) in metadata {
        context.metadata.insert((*k).to_string(), (*v).to_string());
    }
    let mut r = AuditRecord::new(
        EventType::AutomaticDecision,
        actor,
        statute.to_string(),
        Uuid::from_u128(7),
        context,
        DecisionResult::Deterministic {
            effect_applied: "approved".into(),
            parameters: HashMap::new(),
        },
        None,
    );
    r.timestamp = at() - chrono::Duration::days(days_ago);
    r
}

/// Links `records` into a chain and seals every hash.
fn chain(mut records: Vec<AuditRecord>) -> AuditResult<Vec<AuditRecord>> {
    let mut previous: Option<String> = None;
    for r in &mut records {
        r.previous_hash = previous.clone();
        r.record_hash = crate::chain::compute_record_hash(r)?;
        previous = Some(r.record_hash.clone());
    }
    Ok(records)
}

fn system() -> Actor {
    Actor::System {
        component: "engine".into(),
    }
}

fn external(id: &str) -> Actor {
    Actor::External {
        system_id: id.into(),
    }
}

fn user(id: &str, role: &str) -> Actor {
    Actor::User {
        user_id: id.into(),
        role: role.into(),
    }
}

#[test]
fn phi_is_classified_by_flag_or_statute_and_gaps_are_reported() {
    let records = vec![
        rec(system(), "medical-1", 1, &[]),
        rec(system(), "medical-1", 1, &[("phi", "false")]),
        rec(system(), "tax-1", 1, &[("phi", "TRUE")]),
        rec(system(), "tax-2", 1, &[]),
        rec(system(), "tax-3", 1, &[("phi", "maybe")]),
    ];
    let policy = HipaaPolicy::default().with_phi_statutes(["medical-1"]);
    let report = HipaaCompliance::generate_audit_report_with(&records, &policy, at());
    // medical-1 (by statute) and tax-1 (by flag); the flag false wins over
    // the statute; tax-2 and tax-3 are unclassified.
    assert_eq!(report.total_access_events, 2);
    assert_eq!(report.generated_at, at());
    assert!(
        report
            .compliance_status
            .starts_with("Incomplete: 2 record(s) without a PHI classification"),
        "{}",
        report.compliance_status
    );

    let classified = vec![rec(system(), "x", 1, &[("phi", "true")])];
    let report = HipaaCompliance::generate_audit_report_with(&classified, &policy, at());
    assert_eq!(report.compliance_status, "Audit trail complete");
    let none = vec![rec(system(), "x", 1, &[("phi", "false")])];
    let report = HipaaCompliance::generate_audit_report_with(&none, &policy, at());
    assert_eq!(report.compliance_status, "No PHI access recorded");
}

#[test]
fn disclosure_purposes_are_aggregated_from_the_records() {
    let records = vec![
        rec(
            external("lab"),
            "s",
            1,
            &[("phi", "true"), ("disclosure_purpose", "treatment")],
        ),
        rec(
            external("cdc"),
            "s",
            1,
            &[("phi", "true"), ("disclosure_purpose", "public health")],
        ),
        rec(
            external("cdc"),
            "s",
            2,
            &[("phi", "true"), ("disclosure_purpose", " public health ")],
        ),
        rec(external("police"), "s", 1, &[("phi", "true")]),
        // A record marked as not involving PHI is not a disclosure; an
        // unclassified external record is (purpose unknown).
        rec(
            external("vendor"),
            "s",
            1,
            &[("phi", "false"), ("disclosure_purpose", "billing")],
        ),
        rec(external("vendor"), "s", 1, &[]),
        // An internal record is not a disclosure.
        rec(
            system(),
            "s",
            1,
            &[("phi", "true"), ("disclosure_purpose", "treatment")],
        ),
    ];
    let report =
        HipaaCompliance::generate_audit_report_with(&records, &HipaaPolicy::default(), at());
    assert_eq!(report.total_disclosures, 5);
    assert_eq!(report.disclosure_purposes.get("treatment"), Some(&1));
    assert_eq!(report.disclosure_purposes.get("public health"), Some(&2));
    assert_eq!(report.disclosure_purposes.get(UNKNOWN_PURPOSE), Some(&2));
    assert_eq!(report.disclosure_purposes.len(), 3);
    assert!(
        report
            .compliance_status
            .contains("2 disclosure(s) without a purpose"),
        "{}",
        report.compliance_status
    );
    assert!(
        report
            .compliance_status
            .contains("1 record(s) without a PHI classification")
    );
}

#[test]
fn the_accounting_leaves_out_treatment_payment_and_operations() {
    let subject = Uuid::from_u128(7);
    let records = vec![
        rec(
            external("lab"),
            "s",
            1,
            &[("phi", "true"), ("disclosure_purpose", "Treatment")],
        ),
        rec(
            external("insurer"),
            "s",
            1,
            &[("phi", "true"), ("disclosure_purpose", "payment")],
        ),
        rec(
            external("cdc"),
            "s",
            1,
            &[("phi", "true"), ("disclosure_purpose", "public health")],
        ),
        rec(external("police"), "s", 1, &[("phi", "true")]),
        // Unclassified: still accounted for, never silently dropped.
        rec(external("researcher"), "s", 1, &[]),
        // Marked as not involving PHI.
        rec(external("vendor"), "s", 1, &[("phi", "false")]),
    ];
    let accounting = HipaaCompliance::accounting_of_disclosures_with(
        &records,
        subject,
        &HipaaPolicy::default(),
        at(),
    );
    assert_eq!(accounting.disclosure_count, 3);
    let purposes: Vec<&str> = accounting
        .disclosures
        .iter()
        .map(|d| d.purpose.as_str())
        .collect();
    assert_eq!(
        purposes,
        ["public health", UNKNOWN_PURPOSE, UNKNOWN_PURPOSE]
    );
    assert_eq!(accounting.disclosures[2].recipient, "researcher");
    // The 0.1.6 entry point keeps it as well.
    assert_eq!(
        HipaaCompliance::accounting_of_disclosures(&records, subject).disclosure_count,
        3
    );
    assert_eq!(accounting.disclosures[0].recipient, "cdc");

    let everything = HipaaPolicy::default().with_accounting_exempt_purposes(Vec::<String>::new());
    let accounting =
        HipaaCompliance::accounting_of_disclosures_with(&records, subject, &everything, at());
    assert_eq!(accounting.disclosure_count, 5);
    let other_subject =
        HipaaCompliance::accounting_of_disclosures_with(&records, Uuid::nil(), &everything, at());
    assert_eq!(other_subject.disclosure_count, 0);
}

#[test]
fn financial_decisions_come_from_the_policy_not_the_statute_text() {
    let records = vec![
        rec(system(), "payment-processing", 1, &[]),
        rec(system(), "financial-reporting", 1, &[]),
        rec(system(), "ledger-close", 1, &[]),
        rec(system(), "ledger-close", 1, &[("sox_financial", "false")]),
        rec(system(), "hr-1", 1, &[("sox_financial", "true")]),
    ];
    let report = SoxCompliance::generate_control_report_with(&records, &SoxPolicy::default(), at());
    assert_eq!(report.total_financial_decisions, 1);
    let policy = SoxPolicy::default().with_financial_statutes(["ledger-close"]);
    let report = SoxCompliance::generate_control_report_with(&records, &policy, at());
    assert_eq!(report.total_financial_decisions, 2);
    assert_eq!(report.generated_at, at());
}

#[test]
fn integrity_follows_the_hash_chain() -> TestResult {
    let records = chain(vec![
        rec(system(), "a", 3, &[]),
        rec(system(), "b", 2, &[]),
        rec(system(), "c", 1, &[]),
    ])?;
    let policy = Iso27001Policy::default();
    assert_eq!(Iso27001Compliance::verify_log_integrity(&records)?, 3);
    assert!(
        Iso27001Compliance::generate_audit_report_with(&records, &policy, at()).integrity_verified
    );
    // A part without its oldest records: refused, unless anchored to the
    // hash of the record before it.
    assert!(matches!(
        Iso27001Compliance::verify_log_integrity(&records[1..]),
        Err(AuditError::TamperDetected(_))
    ));
    assert!(
        !Iso27001Compliance::generate_audit_report_with(&records[1..], &policy, at())
            .integrity_verified
    );
    let anchored = Iso27001Policy::default().with_chain_anchor(records[0].record_hash.clone());
    assert!(
        Iso27001Compliance::generate_audit_report_with(&records[1..], &anchored, at())
            .integrity_verified
    );
    assert_eq!(
        Iso27001Compliance::verify_log_integrity_from(
            &records[1..],
            Some(&records[0].record_hash)
        )?,
        2
    );
    // The anchor must be the right one.
    assert!(
        Iso27001Compliance::verify_log_integrity_from(&records[2..], Some(&records[0].record_hash))
            .is_err()
    );
    assert!(
        !Iso27001Compliance::generate_audit_report_with(&records, &anchored, at())
            .integrity_verified
    );

    // An edited field.
    let mut edited = records.clone();
    edited[1].statute_id = "edited".into();
    assert!(
        !Iso27001Compliance::generate_audit_report_with(&edited, &policy, at()).integrity_verified
    );
    // A removed record: the link breaks although every hash is intact.
    let gap = vec![records[0].clone(), records[2].clone()];
    assert!(matches!(
        Iso27001Compliance::verify_log_integrity(&gap),
        Err(AuditError::TamperDetected(_))
    ));
    // Reordering.
    let reordered = vec![records[1].clone(), records[0].clone()];
    assert!(Iso27001Compliance::verify_log_integrity(&reordered).is_err());
    // A 0.1.6 hash, an empty hash and an empty set.
    let mut legacy = records.clone();
    legacy[0].record_hash = "00ff00ff00ff00ff".into();
    assert!(Iso27001Compliance::verify_log_integrity(&legacy).is_err());
    let mut blank = records.clone();
    blank[2].record_hash = String::new();
    assert!(Iso27001Compliance::verify_log_integrity(&blank).is_err());
    assert!(Iso27001Compliance::verify_log_integrity(&[]).is_err());
    Ok(())
}

#[test]
fn expired_records_make_retention_non_compliant() -> TestResult {
    let records = chain(vec![
        rec(system(), "kept-forever", 400, &[]),
        rec(system(), "ordinary", 200, &[]),
        rec(system(), "ordinary", 10, &[]),
    ])?;
    let policy =
        crate::retention::RetentionPolicy::new(365).with_exemptions(vec!["kept-forever".into()]);
    let status = Iso27001Compliance::retention_status(&records, &policy, at());
    assert!(status.compliant);
    assert_eq!(status.max_age_days, 365);

    let strict = crate::retention::RetentionPolicy::new(90);
    let status = Iso27001Compliance::retention_status(&records, &strict, at());
    assert!(!status.compliant);
    assert_eq!(status.overdue_records, 2);

    let with = Iso27001Policy::default().with_retention(policy);
    assert!(
        Iso27001Compliance::generate_audit_report_with(&records, &with, at()).retention_compliant
    );
    let with_strict = Iso27001Policy::default().with_retention(strict);
    assert!(
        !Iso27001Compliance::generate_audit_report_with(&records, &with_strict, at())
            .retention_compliant
    );
    // Without a policy compliance cannot be shown.
    let without = Iso27001Policy::default();
    assert!(
        !Iso27001Compliance::generate_audit_report_with(&records, &without, at())
            .retention_compliant
    );
    Ok(())
}

fn control<'a>(report: &'a Iso27001ControlReport, id: &str) -> Option<&'a Iso27001Control> {
    report.controls.iter().find(|c| c.control_id == id)
}

#[test]
fn controls_are_derived_from_evidence() -> TestResult {
    let retention = crate::retention::RetentionPolicy::new(365);
    let policy = Iso27001Policy::default().with_retention(retention);

    let system_only = chain(vec![
        rec(system(), "a", 1, &[]),
        rec(user("u1", "clerk"), "a", 1, &[]),
    ])?;
    let report = Iso27001Compliance::validate_security_controls_with(&system_only, &policy, at());
    assert_eq!(report.total_controls_assessed, 4);
    let a1243 = control(&report, "A.12.4.3").ok_or("A.12.4.3")?;
    assert_eq!(a1243.status, CONTROL_NOT_IMPLEMENTED);
    assert_eq!(a1243.evidence_count, 0);
    assert_eq!(report.overall_status, "Partial compliance");

    let complete = chain(vec![
        rec(system(), "a", 1, &[]),
        rec(user("root", " Operator "), "a", 1, &[]),
    ])?;
    let report = Iso27001Compliance::validate_security_controls_with(&complete, &policy, at());
    for c in &report.controls {
        assert_eq!(c.status, CONTROL_IMPLEMENTED, "{c:?}");
    }
    assert_eq!(
        control(&report, "A.12.4.3")
            .ok_or("A.12.4.3")?
            .evidence_count,
        1
    );
    assert_eq!(
        control(&report, "A.12.4.2")
            .ok_or("A.12.4.2")?
            .evidence_count,
        2
    );
    assert_eq!(report.overall_status, "Compliant");

    // A custom role set.
    let auditors = Iso27001Policy::default().with_admin_roles(["auditor"]);
    let report = Iso27001Compliance::validate_security_controls_with(&complete, &auditors, at());
    assert_eq!(
        control(&report, "A.12.4.3").ok_or("A.12.4.3")?.status,
        CONTROL_NOT_IMPLEMENTED
    );
    // No retention policy: A.18.1.3 is not assessed.
    assert_eq!(
        control(&report, "A.18.1.3").ok_or("A.18.1.3")?.status,
        CONTROL_NOT_ASSESSED
    );

    // Tampering takes A.12.4.2 down.
    let mut tampered = complete.clone();
    tampered[0].statute_id = "edited".into();
    let report = Iso27001Compliance::validate_security_controls_with(&tampered, &policy, at());
    assert_eq!(
        control(&report, "A.12.4.2").ok_or("A.12.4.2")?.status,
        CONTROL_NOT_IMPLEMENTED
    );

    // No records at all.
    let report = Iso27001Compliance::validate_security_controls_with(&[], &policy, at());
    assert_eq!(
        control(&report, "A.12.4.1").ok_or("A.12.4.1")?.status,
        CONTROL_NOT_IMPLEMENTED
    );
    assert_eq!(
        control(&report, "A.12.4.2").ok_or("A.12.4.2")?.status,
        CONTROL_NOT_ASSESSED
    );
    assert_eq!(
        control(&report, "A.18.1.3").ok_or("A.18.1.3")?.status,
        CONTROL_NOT_ASSESSED
    );
    Ok(())
}

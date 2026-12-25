//! Regression tests for the compliance and deadline reports found by the
//! review of 0.1.7 to state things nobody established. Those of the first
//! part use the 0.1.6 entry points and failed before the fix.
#![allow(deprecated)] // the 0.1.6 CCPA entry points are tested on purpose

use crate::compliance::{CcpaCompliance, CcpaOptOutRegister, CcpaPolicy, SoxCompliance, SoxPolicy};
use crate::regulatory_automation::deadline_manager::DeadlinePriority;
use crate::regulatory_automation::{
    ComplianceDashboard, Deadline, DeadlineManager, ReminderConfig,
};
use crate::{Actor, AuditRecord, DecisionContext, DecisionResult, EventType};
use chrono::{DateTime, Duration, Utc};
use legalis_core::clock::FixedClock;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

fn record(user: &str, subject: u128, metadata: &[(&str, &str)]) -> AuditRecord {
    let mut context = DecisionContext::default();
    for (k, v) in metadata {
        context.metadata.insert((*k).into(), (*v).into());
    }
    AuditRecord::new(
        EventType::AutomaticDecision,
        Actor::User {
            user_id: user.into(),
            role: "clerk".into(),
        },
        "ledger".into(),
        Uuid::from_u128(subject),
        context,
        DecisionResult::Deterministic {
            effect_applied: "booked".into(),
            parameters: HashMap::new(),
        },
        None,
    )
}

fn deadline(title: &str, due: DateTime<Utc>) -> Deadline {
    Deadline::new(
        title.into(),
        "GDPR".into(),
        "report".into(),
        due,
        DeadlinePriority::High,
    )
}

/// Far enough from any real clock that the outcome does not depend on it.
fn long_past() -> DateTime<Utc> {
    DateTime::<Utc>::UNIX_EPOCH
}

#[test]
fn ccpa_reports_do_not_invent_what_was_not_configured() {
    let subject = Uuid::from_u128(1);
    let none = CcpaCompliance::generate_access_report(&[], subject);
    assert!(none.data_categories.is_empty());
    let report = CcpaCompliance::generate_access_report(&[record("u", 1, &[])], subject);
    assert_eq!(report.data_categories, ["Decision Records"]);
    assert!(report.business_purpose.contains("Not configured"));
    assert_ne!(report.retention_period_days, 365);
    assert!(
        CcpaCompliance::process_deletion_request(&[record("u", 1, &[])], subject)
            .is_err_and(|e| e.is_not_configured())
    );
    let opt_out = CcpaCompliance::process_opt_out_request(subject);
    assert!(opt_out.status.starts_with("Not processed"), "{opt_out:?}");
    let text = serde_json::to_string(&opt_out).expect("json");
    let back: crate::compliance::CcpaOptOutReport = serde_json::from_str(&text).expect("back");
    assert_eq!(back.effective_date, opt_out.effective_date);
    assert!(back.effective_date > back.processed_at);
}

#[test]
fn sox_controls_without_evidence_are_not_effective() {
    let report = SoxCompliance::generate_control_report(&[]);
    assert!(report.control_effectiveness.starts_with("Not assessed"));
    let report = SoxCompliance::generate_control_report(&[record("u", 1, &[])]);
    assert_eq!(
        report.control_effectiveness,
        "Not assessed (1 unclassified record; segregation of duties not assessed)"
    );
}

#[test]
fn two_records_of_one_user_are_not_a_segregation_violation() {
    let records = [record("u", 1, &[]), record("u", 2, &[])];
    let report = SoxCompliance::validate_segregation_of_duties(&records);
    assert!(report.violations.is_empty());
    assert_eq!(report.compliance_status, "Not assessed");
}

#[test]
fn a_late_completion_is_not_on_time() {
    let mut manager = DeadlineManager::new();
    let late = manager.add_deadline(deadline("late", long_past()));
    manager.complete_deadline(late).expect("complete");
    assert_eq!(manager.get_statistics().on_time_rate, 0.0);

    // An open deadline in the future says nothing yet.
    let mut manager = DeadlineManager::new();
    let early = manager.add_deadline(deadline("early", DateTime::<Utc>::MAX_UTC));
    manager.complete_deadline(early).expect("complete");
    manager.add_deadline(deadline("open", DateTime::<Utc>::MAX_UTC));
    assert_eq!(manager.get_statistics().on_time_rate, 100.0);
    let nothing = DeadlineManager::new().get_statistics();
    assert!(nothing.on_time_rate.is_nan());
    let text = serde_json::to_string(&nothing).expect("json");
    let back: crate::regulatory_automation::deadline_manager::DeadlineStatistics =
        serde_json::from_str(&text).expect("back");
    assert!(back.on_time_rate.is_nan());
}

#[test]
fn an_overdue_deadline_is_reported_once_and_far_limits_do_not_panic() {
    let mut manager = DeadlineManager::new();
    manager.add_deadline(deadline("past", long_past()));
    assert_eq!(manager.check_reminders().len(), 1);
    assert!(manager.check_reminders().is_empty());
    for days in [i64::MAX, i64::MIN] {
        let _ = manager.get_upcoming_deadlines(days);
    }
    assert_eq!(manager.get_upcoming_deadlines(i64::MAX).len(), 1);
}

#[test]
fn an_empty_dashboard_has_no_pass_rate() {
    let mut dashboard = ComplianceDashboard::new();
    assert!(
        dashboard
            .export_html()
            .contains("Integrity Pass Rate: not measured")
    );
    dashboard
        .update_metrics(&[record("u", 1, &[])])
        .expect("metrics");
    assert!(
        dashboard
            .export_html()
            .contains("Integrity Pass Rate: 100.00%")
    );
    dashboard.update_metrics(&[]).expect("metrics");
    assert!(
        dashboard
            .export_html()
            .contains("Integrity Pass Rate: not measured")
    );
    assert!(dashboard.metrics().earliest_record.is_none());
    let text = serde_json::to_string(dashboard.metrics()).expect("json");
    let back: crate::regulatory_automation::DashboardMetrics =
        serde_json::from_str(&text).expect("back");
    assert!(back.integrity_pass_rate.is_nan());
}

// The second part tests what the fixes added.

#[test]
fn ccpa_reports_follow_the_policy() {
    let at = long_past() + Duration::days(1000);
    let subject = Uuid::from_u128(1);
    let mut records = vec![
        record("u", 1, &[]),
        record("u", 1, &[]),
        record("u", 1, &[("legal_hold", "true")]),
        record("u", 1, &[]),
        record("u", 2, &[]),
    ];
    for (r, days_ago) in records.iter_mut().zip([100, 10, 100, 100, 1]) {
        r.timestamp = at - Duration::days(days_ago);
    }
    records[3].statute_id = "tax".into();
    records[3]
        .context
        .attributes
        .insert("age".into(), "40".into());
    let access = |policy: &CcpaPolicy| {
        CcpaCompliance::generate_access_report_with(&records, subject, policy, at)
    };
    let policy = CcpaPolicy::default().with_business_purpose("Benefit decisions");
    assert!(access(&policy).is_err_and(|e| e.is_not_configured()));
    let report = access(&policy.with_retention_days(90)).expect("report");
    assert_eq!(report.business_purpose, "Benefit decisions");
    assert_eq!(
        (report.total_records, report.retention_period_days),
        (4, 90)
    );
    assert_eq!(
        report.data_categories,
        ["Decision Records", "Personal Attributes"]
    );

    let delete = |policy: &CcpaPolicy| {
        CcpaCompliance::process_deletion_request_with(&records, subject, policy, at)
    };
    assert!(delete(&CcpaPolicy::default()).is_err_and(|e| e.is_not_configured()));
    let report = delete(&CcpaPolicy::default().without_exemptions()).expect("report");
    assert_eq!((report.deletable_count, report.exempt_count), (3, 1));
    let policy = CcpaPolicy::default()
        .with_required_retention(30, "Accounting law")
        .with_exempt_statute("tax", "Tax law");
    let report = delete(&policy).expect("report");
    assert_eq!((report.deletable_count, report.exempt_count), (1, 3));
    for reason in ["Accounting law", "Tax law", "Legal hold"] {
        assert_eq!(report.exemption_reasons.get(reason), Some(&1), "{reason}");
    }
    let report = delete(&policy.with_legal_holds([subject])).expect("report");
    assert_eq!((report.deletable_count, report.exempt_count), (0, 4));
}

#[test]
fn an_opt_out_is_kept() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("opt-outs.json");
    let (one, two) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let at = long_past();
    let later = at + Duration::days(1);
    let mut first = CcpaOptOutRegister::open(&path).expect("open");
    let mut second = CcpaOptOutRegister::open(&path).expect("open");
    let report =
        CcpaCompliance::process_opt_out_request_with(&mut first, one, at).expect("opt out");
    assert_eq!(report.effective_date, at);
    CcpaCompliance::process_opt_out_request_with(&mut second, two, later).expect("opt out");
    // Asking again does not move the date.
    let again =
        CcpaCompliance::process_opt_out_request_with(&mut second, one, later).expect("again");
    assert_eq!(again.effective_date, at);
    let mut fresh = CcpaOptOutRegister::open(&path).expect("open");
    assert_eq!(fresh.opt_outs().count(), 2);
    assert!(fresh.is_opted_out(one, at));
    assert!(!fresh.is_opted_out(two, at));
    assert!(fresh.withdraw(one).expect("withdraw"));
    first.refresh().expect("refresh");
    assert!(!first.is_opted_out(one, later));

    // A damaged register is an error, not an empty one, and takes nothing.
    std::fs::write(&path, b"{").expect("write");
    assert!(CcpaOptOutRegister::open(&path).is_err());
    assert!(first.opt_out(one, at).is_err());
    assert!(!first.is_opted_out(one, later));
}

#[test]
fn conflicting_duties_on_one_transaction_are_violations() {
    let duty = |user: &str, subject: u128, duty: &str| {
        record(
            user,
            subject,
            &[("sox_duty", duty), ("sox_financial", "true")],
        )
    };
    let policy = SoxPolicy::default().with_conflicting_duties([("initiate", "approve")]);
    let at = long_past();
    let check = |records: &[AuditRecord]| {
        SoxCompliance::validate_segregation_of_duties_with(records, &policy, at)
    };
    // Different transactions, different users, no conflicting pair.
    let fine = [
        duty("ann", 1, "initiate"),
        duty("ann", 2, "approve"),
        duty("bob", 1, "approve"),
        duty("ann", 1, "record"),
    ];
    assert_eq!(check(&fine).compliance_status, "Compliant");
    let report = SoxCompliance::generate_control_report_with(&fine, &policy, at);
    assert_eq!(report.control_effectiveness, "Effective");
    assert_eq!(check(&fine[3..]).compliance_status, "Not assessed");

    let bad = [duty("ann", 1, "approve"), duty("ann", 1, "initiate")];
    let report = check(&bad);
    assert_eq!(report.compliance_status, "Violations detected");
    assert_eq!(report.total_violations, 1);
    assert_eq!(report.violations[0].actor, "ann");
    assert_eq!(report.violations[0].record_count, 2);
    let report = SoxCompliance::generate_control_report_with(&bad, &policy, at);
    assert_eq!(report.control_effectiveness, "Needs review");
    assert_eq!(report.segregation_violations.len(), 1);
}

#[test]
fn a_reminder_is_given_once_even_when_its_day_was_missed() {
    let start = long_past();
    let manager_at = |manager: DeadlineManager, hours: i64| {
        manager.with_clock(Arc::new(FixedClock::new(start + Duration::hours(hours))))
    };
    let mut manager = DeadlineManager::with_reminders(ReminderConfig {
        remind_before_days: vec![7, 3, 1],
        notify_overdue: true,
    });
    let mut item = deadline("d", start + Duration::days(10));
    let id = manager.add_deadline(item.clone());
    let mut seen = Vec::new();
    // 10 days before, 5 (the 7th was missed), 5 again, 12 h, 1 h late, 3 days late.
    for hours in [0, 120, 121, 228, 241, 312] {
        manager = manager_at(manager, hours);
        seen.push(
            manager
                .check_reminders()
                .into_iter()
                .map(|n| n.message)
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(
        seen,
        [
            vec![],
            vec!["Reminder: d deadline in 5 days".to_string()],
            vec![],
            vec!["Reminder: d deadline in 1 day".to_string()],
            vec!["OVERDUE: d deadline passed less than a day ago".to_string()],
            vec![],
        ]
    );
    assert_eq!(manager.all_notifications().len(), 3);
    assert_eq!(manager.get_statistics().measured_on_time_rate(), Some(0.0));
    // The same deadline with a new date starts again.
    item.due_date = start + Duration::days(15);
    assert_eq!(manager.add_deadline(item), id);
    assert_eq!(manager.check_reminders().len(), 1);
    manager.complete_deadline(id).expect("complete");
    assert_eq!(
        manager.get_statistics().measured_on_time_rate(),
        Some(100.0)
    );
}

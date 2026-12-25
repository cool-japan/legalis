//! Regression probes for the statistics, responses and reports that were
//! constants or did nothing in 0.1.6. Every test here was run against the
//! old code first and failed there.

use crate::autonomous::{
    ActionStatus, AutonomousComplianceEngine, AutonomousConfig, RemediationKind,
};
use crate::behavioral::BehavioralRecognizer;
use crate::bias::BiasDetector;
use crate::dashboard::LiveDashboard;
use crate::incident_response::{
    EscalationPolicy, IncidentCategory, IncidentResponder, IncidentSeverity, Playbook,
    PlaybookActionType, PlaybookStep, PlaybookTrigger,
};
use crate::integrity::parallel::SamplingVerifier;
use crate::privacy::DifferentialPrivacy;
use crate::regulator::{ExportConfig, RegulatoryExporter, RegulatoryFormat};
use crate::regulatory_automation::multi_regulation::{
    ComplianceStatus, MultiRegulationTracker, RegulationCompliance, RegulationType,
};
use crate::streaming::{AggregationOp, StreamingAnalyzer};
use crate::timeseries::{TimeBucket, TimeSeriesQuery};
use crate::trend_forecast::{ForecastMetric, TrendForecaster};
use crate::watchdog::{MonitoredComponent, Watchdog};
use crate::{Actor, AuditRecord, DecisionContext, DecisionResult, EventType};
use chrono::{DateTime, Duration, TimeZone, Utc};
use std::collections::HashMap;
use uuid::Uuid;

fn record(statute: &str, subject: Uuid, at: DateTime<Utc>, result: DecisionResult) -> AuditRecord {
    let mut r = AuditRecord::new(
        EventType::AutomaticDecision,
        Actor::System {
            component: "engine".to_string(),
        },
        statute.to_string(),
        subject,
        DecisionContext::default(),
        result,
        None,
    );
    r.timestamp = at;
    r.relink(None);
    r
}

fn det() -> DecisionResult {
    DecisionResult::Deterministic {
        effect_applied: "approved".to_string(),
        parameters: HashMap::new(),
    }
}

fn void() -> DecisionResult {
    DecisionResult::Void {
        reason: "logic error".to_string(),
    }
}

fn now() -> DateTime<Utc> {
    Utc::now()
}

#[test]
fn autonomous_applied_threshold_changes_the_policy() {
    let records: Vec<_> = (0..10)
        .map(|i| {
            record(
                "s",
                Uuid::new_v4(),
                now() - Duration::hours(i),
                DecisionResult::Overridden {
                    original_result: Box::new(det()),
                    new_result: Box::new(void()),
                    justification: "j".to_string(),
                },
            )
        })
        .collect();
    let mut engine = AutonomousComplianceEngine::new(AutonomousConfig {
        apply_remediation: true,
        attest: false,
        forecast: false,
        ..Default::default()
    });
    let report = engine.run(&records).expect("run");
    for action in &report.remediation.actions {
        if let RemediationKind::TightenPolicyThreshold { .. } = action.kind
            && action.status == ActionStatus::Applied
        {
            assert!(
                !action.detail.starts_with("recorded"),
                "marked Applied but only recorded: {}",
                action.detail
            );
        }
    }
    assert!(
        report
            .remediation
            .actions
            .iter()
            .all(|a| !a.detail.starts_with("recorded"))
    );
}

#[test]
fn playbook_without_executor_takes_no_action() {
    let mut responder = IncidentResponder::new();
    responder.add_playbook(Playbook {
        id: "p".into(),
        name: "p".into(),
        description: String::new(),
        triggers: vec![PlaybookTrigger::Severity(IncidentSeverity::Critical)],
        steps: vec![PlaybookStep {
            order: 1,
            action_type: PlaybookActionType::Contain,
            description: "contain".into(),
            required: true,
        }],
        auto_execute: true,
    });
    let id = responder.create_incident(
        IncidentSeverity::Critical,
        IncidentCategory::DataBreach,
        "t".into(),
        "d".into(),
    );
    assert!(
        responder
            .get_incident(id)
            .expect("incident")
            .actions_taken
            .is_empty()
    );
}

#[test]
fn escalation_is_not_repeated_on_every_call() {
    let mut responder = IncidentResponder::new();
    responder.add_escalation_policy(EscalationPolicy {
        id: "e".into(),
        name: "e".into(),
        severity_threshold: IncidentSeverity::Low,
        time_threshold_minutes: -1,
        escalation_chain: vec!["boss".into()],
    });
    let id = responder.create_incident(
        IncidentSeverity::High,
        IncidentCategory::DataBreach,
        "t".into(),
        "d".into(),
    );
    responder.check_escalations();
    responder.check_escalations();
    assert!(
        responder
            .get_incident(id)
            .expect("incident")
            .actions_taken
            .len()
            <= 1
    );
}

#[test]
fn watchdog_does_not_report_constant_metrics() {
    let mut watchdog = Watchdog::new();
    if let Ok(check) = watchdog.health_check(MonitoredComponent::Storage) {
        assert_ne!(check.metrics.cpu_usage, Some(25.0));
        assert_ne!(check.metrics.disk_usage, Some(45.0));
    }
}

#[test]
fn recovery_without_handler_is_not_a_success() {
    let mut watchdog = Watchdog::new();
    assert!(!watchdog.attempt_recovery().is_ok_and(|r| r.success));
}

#[test]
fn flows_ending_void_lower_the_success_rate() {
    let mut records = Vec::new();
    for i in 0..6 {
        let subject = Uuid::new_v4();
        let at = now() - Duration::hours(i);
        records.push(record("a", subject, at, det()));
        records.push(record("b", subject, at + Duration::seconds(1), void()));
    }
    let flows = BehavioralRecognizer::new()
        .detect_decision_flows(&records)
        .expect("flows");
    assert_eq!(flows[0].success_rate, 0.0);
}

#[test]
fn rapid_sequence_confidence_depends_on_the_evidence() {
    let base = now() - Duration::hours(3);
    let records: Vec<_> = (0..200)
        .map(|i| record("a", Uuid::new_v4(), base + Duration::seconds(i), det()))
        .collect();
    let patterns = BehavioralRecognizer::new()
        .analyze(&records)
        .expect("analyze");
    let rapid = patterns
        .iter()
        .find(|p| p.description.starts_with("Rapid"))
        .expect("rapid pattern");
    assert!(rapid.confidence > 0.9, "{}", rapid.confidence);
}

#[test]
fn decision_time_is_measured() {
    let base = now() - Duration::hours(3);
    let records: Vec<_> = (0..5)
        .map(|i| record("a", Uuid::new_v4(), base + Duration::seconds(10 * i), det()))
        .collect();
    let profiles = BehavioralRecognizer::new()
        .profile_actors(&records)
        .expect("profiles");
    assert!((profiles[0].avg_decision_time_seconds - 10.0).abs() < 1e-9);
}

#[test]
fn bias_report_carries_the_chi_square_statistic() {
    let mut records = Vec::new();
    for i in 0..100 {
        records.push(record(
            "a",
            Uuid::new_v4(),
            now(),
            if i < 90 { det() } else { void() },
        ));
        records.push(record(
            "b",
            Uuid::new_v4(),
            now(),
            if i < 30 { det() } else { void() },
        ));
    }
    let report = BiasDetector::new().analyze(&records).expect("analyze");
    // 2x2 table [[90,10],[30,70]] without continuity correction.
    assert!((report.statistics.chi_square - 75.0).abs() < 1e-9);
}

#[test]
fn dashboard_memory_grows_with_the_data() {
    let empty = LiveDashboard::new();
    empty.record_performance(1.0);
    let before = empty
        .snapshot()
        .performance
        .expect("perf")
        .memory_usage_bytes;
    for i in 0..5000 {
        empty.record_performance(f64::from(i));
    }
    let after = empty
        .snapshot()
        .performance
        .expect("perf")
        .memory_usage_bytes;
    assert!(after > before, "{before} -> {after}");
}

#[test]
fn sampling_is_not_a_fixed_stride() {
    let mut records: Vec<_> = (0..10)
        .map(|i| record("a", Uuid::new_v4(), now() + Duration::seconds(i), det()))
        .collect();
    let mut prev = None;
    for r in &mut records {
        r.relink(prev.clone());
        prev = Some(r.record_hash.clone());
    }
    records[1].statute_id = "forged".into();
    let verifier = SamplingVerifier::new(0.5);
    assert!((0..200).any(|_| verifier.verify_sample(&records).is_err()));
}

#[test]
fn dp_results_do_not_carry_the_true_value() {
    let records = vec![record("a", Uuid::new_v4(), now(), det())];
    let result = DifferentialPrivacy::standard().count_query(&records, |_| true);
    let json = serde_json::to_string(&result).expect("json");
    assert!(!json.contains("true_value"), "{json}");
}

#[test]
fn gdpr_export_without_a_profile_invents_no_legal_basis() {
    let records = vec![record("a", Uuid::new_v4(), now(), det())];
    let report = crate::ComplianceReport {
        total_decisions: 1,
        automatic_decisions: 1,
        discretionary_decisions: 0,
        human_overrides: 0,
        integrity_verified: true,
        generated_at: now(),
    };
    let out = RegulatoryExporter::export(
        &records,
        &ExportConfig::new(RegulatoryFormat::GdprCompliant),
        &report,
    );
    assert!(out.is_err(), "{out:?}");
}

#[test]
fn data_minimization_is_not_met_without_a_check() {
    let records = vec![record("a", Uuid::new_v4(), now(), det())];
    let mut tracker = MultiRegulationTracker::new();
    tracker.register_regulation(RegulationCompliance {
        regulation_type: RegulationType::CCPA,
        status: ComplianceStatus::NonCompliant,
        last_assessed: now(),
        compliance_percentage: 0.0,
        outstanding_issues: Vec::new(),
    });
    let status = tracker
        .update_compliance(RegulationType::CCPA, &records)
        .expect("update");
    assert_ne!(status, ComplianceStatus::Compliant);
}

#[test]
fn stream_sum_is_not_the_record_count() {
    let analyzer = StreamingAnalyzer::new();
    let mut r = record("a", Uuid::new_v4(), now(), det());
    r.context.attributes.insert("amount".into(), "40".into());
    analyzer.process(r).expect("process");
    assert_eq!(
        analyzer
            .aggregate(AggregationOp::Sum, "amount")
            .expect("sum"),
        40.0
    );
}

#[test]
fn monthly_buckets_start_at_the_month() {
    let at = Utc
        .with_ymd_and_hms(2024, 3, 17, 5, 0, 0)
        .single()
        .expect("date");
    let series = TimeSeriesQuery::new(TimeBucket::Monthly)
        .execute(&[record("a", Uuid::new_v4(), at, det())])
        .expect("series");
    assert_eq!(
        series.points[0].timestamp,
        Utc.with_ymd_and_hms(2024, 3, 1, 0, 0, 0)
            .single()
            .expect("date")
    );
}

#[test]
fn unregistered_custom_metric_is_not_zero() {
    let records = vec![record("a", Uuid::new_v4(), now(), det())];
    assert!(
        TrendForecaster::new()
            .forecast(&records, ForecastMetric::Custom("x".into()))
            .is_err()
    );
}

#[test]
fn accuracy_is_r_squared() {
    let mut records = Vec::new();
    // Days with 1, 2, ... 10 decisions: a perfect line.
    for day in 0..10 {
        for _ in 0..=day {
            records.push(record(
                "a",
                Uuid::new_v4(),
                now() - Duration::days(10 - day),
                det(),
            ));
        }
    }
    let forecast = TrendForecaster::new()
        .forecast(&records, ForecastMetric::Volume)
        .expect("forecast");
    assert!(
        (forecast.accuracy - 1.0).abs() < 1e-9,
        "{}",
        forecast.accuracy
    );
}

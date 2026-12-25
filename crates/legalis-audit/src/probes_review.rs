//! Regression tests for the defects found by the review of 0.1.7: renderers
//! and exports, schedules and durations. Every test was run against the code
//! before the fix and failed there.

use crate::export;
use crate::interactive::{InteractiveReportConfig, InteractiveReportGenerator};
use crate::regulator::{ExportConfig, RegulatoryExporter, RegulatoryFormat};
use crate::regulatory_automation::compliance_dashboard::{
    AlertSeverity, ComplianceAlert, ComplianceDashboard,
};
use crate::retention::RetentionPolicy;
use crate::scheduler::{ReportFormat, ReportScheduler, ScheduleFrequency, ScheduledReportConfig};
use crate::templates::{FieldFormat, FieldType, ReportTemplate, SummaryField};
use crate::timeline::TimelineReconstructor;
use crate::{
    Actor, AuditRecord, AuditTrail, ComplianceReport, DecisionContext, DecisionResult,
    EvaluatedCondition, EventType,
};
use chrono::{DateTime, TimeZone, Utc};
use uuid::Uuid;

const SCRIPT: &str = "<script>alert('x')</script>";

fn at() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 3, 4, 5, 6, 7)
        .single()
        .expect("time")
}

fn record(actor: Actor, statute: &str, result: DecisionResult) -> AuditRecord {
    let mut context = DecisionContext::default();
    context
        .attributes
        .insert("income".into(), "secret-income \"1,2\"".into());
    context.metadata.insert("note".into(), "a & b".into());
    context.evaluated_conditions.push(EvaluatedCondition {
        description: "income < limit".into(),
        result: true,
        input_value: Some("10".into()),
        threshold: Some("20".into()),
    });
    let mut r = AuditRecord::new(
        EventType::HumanOverride,
        actor,
        statute.to_string(),
        Uuid::from_u128(7),
        context,
        result,
        None,
    );
    r.id = Uuid::from_u128(9);
    r.timestamp = at();
    r.relink(None);
    r
}

fn user() -> Actor {
    Actor::User {
        user_id: "user-secret".into(),
        role: "role-secret".into(),
    }
}

fn void(reason: &str) -> DecisionResult {
    DecisionResult::Void {
        reason: reason.into(),
    }
}

fn report() -> ComplianceReport {
    ComplianceReport {
        total_decisions: 1,
        automatic_decisions: 0,
        discretionary_decisions: 0,
        human_overrides: 1,
        integrity_verified: true,
        generated_at: at(),
    }
}

/// A strict RFC 4180 reader: rows of fields.
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted => {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                    assert!(
                        matches!(chars.peek(), None | Some(',') | Some('\n') | Some('\r')),
                        "text after a closing quote"
                    );
                }
            }
            c if quoted => field.push(c),
            '"' => {
                assert!(field.is_empty(), "quote inside a bare field");
                quoted = true;
            }
            ',' => row.push(std::mem::take(&mut field)),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            c => field.push(c),
        }
    }
    assert!(!quoted, "unterminated quote");
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

#[test]
fn csv_export_parses_back_for_every_actor_and_hostile_text() {
    let hostile = "art-1, para 2\nforged-row,\"x\"";
    let actors = [
        Actor::System {
            component: "eng,ine".into(),
        },
        user(),
        Actor::External {
            system_id: "e\"xt\n,".into(),
        },
    ];
    let records: Vec<_> = actors
        .into_iter()
        .map(|a| record(a, hostile, void("r")))
        .collect();
    let mut out = Vec::new();
    export::to_csv(&records, &mut out).expect("csv");
    let rows = parse_csv(&String::from_utf8(out).expect("utf-8"));
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|r| r.len() == 8));
    assert_eq!(rows[1][3], "System(eng,ine)");
    assert_eq!(rows[2][3], "User(user-secret, role-secret)");
    assert_eq!(rows[3][3], "External(e\"xt\n,)");
    assert!(rows[1..].iter().all(|r| r[4] == hostile));
}

#[test]
fn csv_exports_neutralise_formulas() {
    for text in ["=1+1", "+1", "-1", "@SUM(A1)", "\t=1", "\r=1"] {
        let r = record(user(), text, void("r"));
        let mut out = Vec::new();
        export::to_csv(std::slice::from_ref(&r), &mut out).expect("csv");
        let rows = parse_csv(&String::from_utf8(out).expect("utf-8"));
        assert_eq!(rows[1][4], format!("'{text}"));
        let regulator = RegulatoryExporter::export(
            std::slice::from_ref(&r),
            &ExportConfig::new(RegulatoryFormat::StandardCsv),
            &report(),
        )
        .expect("export");
        assert_eq!(parse_csv(&regulator)[1][5], format!("'{text}"));
        let template = ReportTemplate::new("t".into())
            .with_summary(false)
            .add_field(FieldFormat::new("S".into(), FieldType::StatuteId));
        let text_out = template.render_csv(std::slice::from_ref(&r)).expect("csv");
        assert_eq!(parse_csv(&text_out)[1][0], format!("'{text}"));
    }
}

#[test]
fn regulator_csv_parses_back_with_every_option() {
    let hostile = "art-1, para 2\nforged-row,x";
    let r = record(user(), hostile, void("why, \"because\"\nx"));
    for bits in 0..8u8 {
        let (context, actor, integrity) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
        let config = ExportConfig::new(RegulatoryFormat::StandardCsv)
            .with_context(context)
            .with_actor_details(actor)
            .with_integrity_data(integrity);
        let text =
            RegulatoryExporter::export(std::slice::from_ref(&r), &config, &report()).expect("csv");
        let rows = parse_csv(&text);
        assert_eq!(rows.len(), 2, "{text}");
        let header = &rows[0];
        assert_eq!(header.len(), rows[1].len());
        assert!(header.iter().all(|h| !h.is_empty()), "{header:?}");
        let cell = |name: &str| {
            header
                .iter()
                .position(|h| h == name)
                .map(|i| rows[1][i].clone())
        };
        assert_eq!(cell("statute_id").as_deref(), Some(hostile));
        assert_eq!(
            cell("decision_outcome").as_deref(),
            Some("Void:why, \"because\"\nx")
        );
        assert_eq!(cell("actor_id").is_some(), actor);
        assert_eq!(text.contains("user-secret"), actor);
        assert_eq!(cell("record_hash").is_some(), integrity);
        assert_eq!(text.contains(&r.record_hash), integrity);
        let written: Option<DecisionContext> =
            cell("context").map(|c| serde_json::from_str(&c).expect("context"));
        assert_eq!(written.is_some(), context);
        if let Some(written) = written {
            assert_eq!(written.attributes, r.context.attributes);
        }
    }
}

#[test]
fn regulator_json_and_xml_honour_every_option() {
    let mut r = record(
        user(),
        "art-1",
        DecisionResult::Overridden {
            original_result: Box::new(DecisionResult::RequiresDiscretion {
                issue: "hard".into(),
                narrative_hint: None,
                assigned_to: Some("assignee-secret".into()),
            }),
            new_result: Box::new(void("void")),
            justification: "because".into(),
        },
    );
    r.previous_hash = Some("sha256:prev".into());
    let person = ["user-secret", "role-secret"];
    for bits in 0..8u8 {
        let (context, actor, integrity) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
        for format in [RegulatoryFormat::DetailedJson, RegulatoryFormat::Xml] {
            let config = ExportConfig::new(format)
                .with_context(context)
                .with_actor_details(actor)
                .with_integrity_data(integrity);
            let text = RegulatoryExporter::export(std::slice::from_ref(&r), &config, &report())
                .expect("export");
            for secret in person {
                assert_eq!(text.contains(secret), actor, "{format:?} {secret} {bits}");
            }
            if format == RegulatoryFormat::DetailedJson || !actor {
                assert_eq!(text.contains("assignee-secret"), actor, "{format:?}");
            }
            assert_eq!(text.contains("secret-income"), context, "{format:?} {bits}");
            assert_eq!(text.contains(&r.record_hash), integrity, "{format:?}");
            assert_eq!(text.contains("sha256:prev"), integrity, "{format:?}");
            if format == RegulatoryFormat::DetailedJson {
                let json: serde_json::Value = serde_json::from_str(&text).expect("json");
                let meta = &json["export_metadata"];
                assert_eq!(meta["includes_context"], context);
                assert_eq!(meta["includes_actor_details"], actor);
                assert_eq!(meta["includes_integrity_data"], integrity);
                if bits == 7 {
                    assert_eq!(
                        json["audit_records"][0],
                        serde_json::to_value(&r).expect("record")
                    );
                }
            }
        }
    }
}

fn assert_no_markup(html: &str, renderer: &str) {
    assert!(!html.contains(SCRIPT), "{renderer} writes raw markup");
    assert!(!html.contains("<img"), "{renderer} writes raw markup");
}

#[test]
fn html_renderers_escape_every_text() {
    let hostile = format!("{SCRIPT}<img src=x onerror=\"y\">");
    let actors = [
        Actor::System {
            component: hostile.clone(),
        },
        Actor::User {
            user_id: hostile.clone(),
            role: hostile.clone(),
        },
        Actor::External {
            system_id: hostile.clone(),
        },
    ];
    let records: Vec<_> = actors
        .into_iter()
        .map(|a| record(a, &hostile, void(&hostile)))
        .collect();
    let html = export::to_html(&records, &report(), &hostile).expect("html");
    assert_no_markup(&html, "export::to_html");
    assert!(html.contains("&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;"));

    let timeline = TimelineReconstructor::reconstruct_chronological(&records, hostile.clone())
        .expect("timeline");
    assert_no_markup(&timeline.to_html(), "Timeline::to_html");

    let template = ReportTemplate::new(hostile.clone())
        .with_description(hostile.clone())
        .with_summary_fields(vec![
            SummaryField::CountByStatute,
            SummaryField::CustomText(hostile.clone()),
        ])
        .add_field(FieldFormat::new(hostile.clone(), FieldType::StatuteId))
        .add_field(FieldFormat::new("Actor".into(), FieldType::Actor));
    assert_no_markup(
        &template.render_html(&records).expect("html"),
        "ReportTemplate::render_html",
    );

    let config = InteractiveReportConfig::new(hostile.clone());
    let html =
        InteractiveReportGenerator::generate(&records, &report(), &config).expect("interactive");
    assert_no_markup(&html, "InteractiveReportGenerator");
    // The page has exactly the script it needs, and the rows it builds in
    // the browser are escaped there.
    assert_eq!(html.matches("</script>").count(), 1);
    assert!(!html.contains("<td>${record."));

    let mut dashboard = ComplianceDashboard::new();
    dashboard.add_alert(ComplianceAlert {
        id: "a".into(),
        regulation: hostile.clone(),
        severity: AlertSeverity::Critical,
        message: hostile,
        created_at: at(),
        resolved: false,
        resolved_at: None,
    });
    assert_no_markup(&dashboard.export_html(), "ComplianceDashboard");
}

#[test]
fn html_report_lists_the_most_recent_records() {
    let records: Vec<_> = (0..60)
        .map(|i| record(user(), &format!("statute-{i:02}"), void("r")))
        .collect();
    let html = export::to_html(&records, &report(), "t").expect("html");
    assert!(html.contains("statute-59"));
    assert!(!html.contains("statute-09"));
}

#[test]
fn template_truncation_respects_characters() {
    let r = record(user(), "法律第百二十三号", void("r"));
    let field = FieldFormat::new("S".into(), FieldType::StatuteId).with_truncate(5);
    assert_eq!(field.extract(&r), "法律...");
}

#[test]
fn extreme_schedules_do_not_panic() {
    for from in [at(), DateTime::<Utc>::MAX_UTC, DateTime::<Utc>::MIN_UTC] {
        for hour in [0, 23, 24, u32::MAX] {
            for day in [0, 1, 6, 28, 31, u32::MAX] {
                let _ = ScheduleFrequency::Daily { hour }.next_run(from);
                let _ = ScheduleFrequency::Weekly { day, hour }.next_run(from);
                let _ = ScheduleFrequency::Monthly { day, hour }.next_run(from);
            }
        }
        for seconds in [0, 1, i64::MAX as u64, u64::MAX] {
            let next = ScheduleFrequency::Interval { seconds }.next_run(from);
            assert!(next >= from);
        }
    }
}

fn scheduled(name: &str, dir: &std::path::Path) -> (ReportScheduler, Uuid) {
    let config = ScheduledReportConfig::new(
        name.to_string(),
        ScheduleFrequency::Interval { seconds: 60 },
        ReportFormat::Json,
        dir.to_path_buf(),
    );
    let id = config.id;
    let mut scheduler = ReportScheduler::new();
    scheduler.add_schedule(config);
    (scheduler, id)
}

#[test]
fn schedule_names_cannot_leave_the_output_directory() {
    let base = tempfile::tempdir().expect("tempdir");
    let out = base.path().join("out");
    std::fs::create_dir_all(base.path().join("escaped")).expect("dir");
    let absolute = base.path().join("escaped").join("y");
    let trail = AuditTrail::new();
    for name in ["../escaped/x", &absolute.display().to_string(), "a\\b:c"] {
        let (mut scheduler, id) = scheduled(name, &out);
        let path = scheduler.generate_report(id, &trail).expect("report");
        assert_eq!(path.parent(), Some(out.as_path()), "{name}");
        assert!(path.exists());
    }
    assert_eq!(
        std::fs::read_dir(base.path().join("escaped"))
            .expect("dir")
            .count(),
        0
    );
    for name in ["", ".", ".."] {
        let (mut scheduler, id) = scheduled(name, &out);
        assert!(scheduler.generate_report(id, &trail).is_err(), "{name:?}");
    }
}

#[test]
fn extreme_retention_and_archive_ages_do_not_panic() {
    let r = record(user(), "s", void("r"));
    assert!(RetentionPolicy::new(i64::MAX).should_retain_at(&r, at()));
    assert!(!RetentionPolicy::new(i64::MIN).should_retain_at(&r, at()));
    use crate::archival::ArchivePolicy;
    assert!(!ArchivePolicy::new(i64::MAX).should_archive_at(&r, at()));
    assert!(ArchivePolicy::new(i64::MIN).should_archive_at(&r, at()));
}

#[test]
fn extreme_windows_do_not_panic() {
    use crate::dashboard::{DashboardConfig, LiveDashboard};
    use crate::streaming::{StreamConfig, StreamingAnalyzer, WindowType};
    use crate::watchdog::{MonitoredComponent, Watchdog, WatchdogConfig};
    for limit in [i64::MAX, i64::MIN, 0] {
        for window_type in [WindowType::Sliding, WindowType::Tumbling] {
            let analyzer = StreamingAnalyzer::with_config(StreamConfig {
                window_size_seconds: limit,
                window_type,
                ..StreamConfig::default()
            });
            analyzer
                .process(record(user(), "s", void("r")))
                .expect("process");
            let metrics = analyzer.current_metrics();
            assert!(metrics.rate.is_finite());
        }
        LiveDashboard::with_config(DashboardConfig {
            history_window_hours: limit,
            ..DashboardConfig::default()
        })
        .update(&[record(user(), "s", void("r"))])
        .expect("update");
        let mut watchdog = Watchdog::with_config(WatchdogConfig {
            history_window_hours: limit,
            ..WatchdogConfig::default()
        });
        watchdog.record_request(true, std::time::Duration::from_millis(1));
        watchdog
            .health_check(MonitoredComponent::Storage)
            .expect("check");
    }
}

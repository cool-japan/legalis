use super::*;
use crate::{
    AuditReportFormat, GeographicRegion, RegistryError, RetentionPolicy, RetentionRule,
    StatuteStatus,
};
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType, Statute};
use std::sync::Arc;

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(seconds, 0).unwrap_or(DateTime::<Utc>::MIN_UTC)
}

fn entry(id: &str, title: &str, effect: &str, jurisdiction: &str) -> StatuteEntry {
    StatuteEntry::new(
        Statute::new(id, title, Effect::new(EffectType::Grant, effect)),
        jurisdiction,
    )
}

fn registry() -> StatuteRegistry {
    StatuteRegistry::new().with_clock(Arc::new(FixedClock::new(at(1_700_000_000))))
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

// --- Metrics ----------------------------------------------------------------

#[test]
fn metrics_count_each_kind_of_operation() -> TestResult {
    let mut r = registry();
    r.register(entry("S1", "A", "e", "JP"))?;
    r.register(entry("S2", "B", "e", "JP"))?;
    assert!(matches!(
        r.register(entry("S1", "A", "e", "JP")),
        Err(RegistryError::DuplicateId(_))
    ));
    assert!(r.get("S1").is_some()); // miss
    assert!(r.get("S1").is_some()); // hit
    assert!(r.get("S9").is_none()); // miss
    let _ = r.get_uncached("S2");
    r.update(
        "S1",
        Statute::new("S1", "A2", Effect::new(EffectType::Grant, "e")),
    )?;
    assert!(
        r.update(
            "S9",
            Statute::new("S9", "x", Effect::new(EffectType::Grant, "e"))
        )
        .is_err()
    );
    r.set_status("S1", StatuteStatus::Active)?;
    r.add_tag("S1", "t")?;
    r.remove_tag("S1", "t")?;
    r.add_metadata("S1", "k", "v")?;
    r.remove_metadata("S1", "k")?;
    let _ = r.full_text_search("a");
    let _ = r.query_by_tag("t");
    let _ = r.fuzzy_search("S", 3);
    r.delete("S2")?;
    let m = r.metrics();
    assert_eq!(m.registrations, 2);
    assert_eq!(m.reads, 4);
    assert_eq!((m.cache_hits, m.cache_misses), (1, 2));
    assert_eq!(m.updates, 1);
    assert_eq!(m.status_changes, 1);
    assert_eq!(m.tag_operations, 2);
    assert_eq!(m.metadata_operations, 2);
    assert_eq!(m.searches, 3);
    assert_eq!(m.deletes, 1);
    assert_eq!(m.validation_failures, 1, "the duplicate id");
    assert_eq!(
        r.failed_operation_count(),
        2,
        "duplicate and unknown update"
    );
    assert_eq!(m.webhook_triggers, 0);
    assert_eq!(m.total_operations(), 2 + 1 + 4 + 3 + 1 + 1 + 2 + 2);

    let _id = r.subscribe_webhook(None, None, |_| {});
    r.add_tag("S1", "u")?;
    assert_eq!(r.metrics().webhook_triggers, 1);
    r.reset_metrics();
    assert_eq!(r.metrics().total_operations(), 0);
    assert_eq!(r.failed_operation_count(), 0);
    Ok(())
}

// --- Health ---------------------------------------------------------------

#[test]
fn health_reports_the_hit_rate_and_measured_size() -> TestResult {
    let mut r = registry();
    r.register(entry("S1", "A", "e", "JP").with_tag("t"))?;
    let _ = r.get("S1");
    let _ = r.get("S1");
    let health = r.health_check();
    assert!(health.status.is_healthy(), "{:?}", health.status);
    assert!((health.cache_hit_rate - 0.5).abs() < 1e-12);
    assert_eq!(health.timestamp, at(1_700_000_000));
    let expected = serde_json::to_vec(&r.statutes)?.len()
        + serde_json::to_vec(&r.versions)?.len()
        + serde_json::to_vec(&r.event_store.events)?.len()
        + serde_json::to_vec(&r.archive)?.len();
    assert_eq!(health.memory_estimate_bytes, expected);
    Ok(())
}

#[test]
fn inconsistent_indexes_and_stale_cache_are_unhealthy() -> TestResult {
    let unhealthy = |r: &StatuteRegistry| {
        !r.health_check().status.is_healthy()
            && matches!(r.health_check().status, HealthStatus::Unhealthy { .. })
    };

    let mut r = registry();
    r.register(entry("S1", "A", "e", "JP").with_tag("t"))?;
    r.tag_index
        .entry("t".into())
        .or_default()
        .insert("ghost".into());
    assert!(unhealthy(&r));

    let mut r = registry();
    r.register(entry("S1", "A", "e", "JP").with_tag("t"))?;
    r.tag_index.clear();
    assert!(unhealthy(&r));

    let mut r = registry();
    r.register(entry("S1", "A", "e", "JP"))?;
    r.jurisdiction_index
        .entry("US".into())
        .or_default()
        .insert("S1".into());
    assert!(unhealthy(&r));

    let mut r = registry();
    r.register(entry("S1", "A", "e", "JP"))?;
    let mut stale = entry("S1", "Old", "e", "JP");
    stale.etag = "stale".into();
    r.cache.put("S1".into(), stale);
    assert!(unhealthy(&r));
    Ok(())
}

// --- Similarity -------------------------------------------------------------

#[test]
fn similarity_matches_independently_computed_values() -> TestResult {
    let a = entry("A", "Alpha beta gamma", "pay benefit", "JP")
        .with_reference("r1")
        .with_reference("r2")
        .with_tag("x");
    let b = entry("B", "alpha BETA delta epsilon", "pay tax", "JP")
        .with_reference("r2")
        .with_reference("r3")
        .with_tag("x")
        .with_tag("y");
    let s = registry().calculate_similarity(&a, &b);
    // Title: 2 / sqrt(3 * 4); body {grant, pay, benefit} vs {grant, pay,
    // tax}: 2 / 3; references 1 / 3; tags 1 / 2.
    let title = 2.0 / 12f64.sqrt();
    let content = (2.0 / 3.0 + 1.0 / 3.0) / 2.0;
    assert!((s.title - title).abs() < 1e-12, "{s:?}");
    assert!((s.content - content).abs() < 1e-12, "{s:?}");
    assert!((s.metadata - 0.5).abs() < 1e-12, "{s:?}");
    assert!((s.overall - (0.4 * title + 0.5 * content + 0.1 * 0.5)).abs() < 1e-12);

    let same = registry().calculate_similarity(&a, &a.clone());
    assert_eq!(
        (same.title, same.content, same.metadata, same.overall),
        (1.0, 1.0, 1.0, 1.0)
    );

    let c = StatuteEntry::new(
        Statute::new(
            "C",
            "Zeta eta",
            Effect::new(EffectType::Prohibition, "smoke"),
        ),
        "US",
    );
    let apart = registry().calculate_similarity(&a, &c);
    assert_eq!(apart.title, 0.0);
    assert_eq!(apart.content, 0.0);
    assert_eq!(apart.metadata, 0.0);
    Ok(())
}

// --- Lineage --------------------------------------------------------------

#[test]
fn lineage_is_kept_bounded_and_queryable() {
    let mut r = registry();
    r.record_lineage(LineageEntry::new(
        "S1".into(),
        LineageOperation::Created,
        "alice".into(),
    ));
    r.record_lineage_operation("S2", LineageOperation::Created, "bob");
    r.record_lineage(LineageEntry::new(
        "S1".into(),
        LineageOperation::Validated {
            rule_name: "v".into(),
        },
        "carol".into(),
    ));
    assert_eq!(r.lineage_of("S1").len(), 2);
    assert_eq!(r.lineage_by_operation("Created").len(), 2);
    assert_eq!(r.lineage_by_operation("Validated").len(), 1);
    assert_eq!(r.lineage_of("S2")[0].timestamp, at(1_700_000_000));
    for i in 0..DEFAULT_LINEAGE_CAPACITY {
        r.record_lineage_operation(format!("X{i}"), LineageOperation::Created, "bulk");
    }
    assert_eq!(r.lineage().entries.len(), DEFAULT_LINEAGE_CAPACITY);
    assert!(r.lineage_of("S1").is_empty(), "oldest dropped first");
}

// --- Audit report -----------------------------------------------------------

/// An RFC 4180 reader written for the test (quoted fields, doubled quotes,
/// CRLF records).
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut records = Vec::new();
    let mut record = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    quoted = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            ',' => record.push(std::mem::take(&mut field)),
            '\r' => {}
            '\n' => {
                record.push(std::mem::take(&mut field));
                records.push(std::mem::take(&mut record));
            }
            other => field.push(other),
        }
    }
    records
}

fn report_registry() -> Result<StatuteRegistry, RegistryError> {
    let mut r = registry();
    r.register(entry("S,1 \"quoted\"", "Benefit act", "pay", "JP"))?;
    r.register(
        entry("S2", "Privacy act", "protect", "DE")
            .with_metadata("contact", "mail officer@example.com today"),
    )?;
    r.register(entry("=cmd", "Formula", "x", "JP"))?;
    let _ = r.get("S2");
    Ok(r)
}

#[test]
fn csv_reports_carry_real_numbers_and_parse_back() -> TestResult {
    let r = report_registry()?;
    let mut config = AuditReportConfig::new("Q4");
    config.format = AuditReportFormat::Csv;
    config.include_operations = true;
    config.include_events = true;
    config.include_pii_scans = true;
    let report = r.generate_audit_report(&config);
    assert_eq!(report.total_operations, 4);
    assert!(report.pii_detections >= 1);
    assert!(report.avg_quality_score > 0.0);
    assert_eq!(report.generated_at, at(1_700_000_000));
    let records = parse_csv(&report.export());
    assert_eq!(records[0], vec!["section", "key", "value", "time"]);
    assert!(records.iter().all(|r| r.len() == 4), "{records:?}");
    let value = |section: &str, key: &str| {
        records
            .iter()
            .find(|r| r[0] == section && r[1] == key)
            .map(|r| r[2].clone())
    };
    assert_eq!(value("summary", "total_operations").as_deref(), Some("4"));
    assert_eq!(value("summary", "total_statutes").as_deref(), Some("3"));
    assert_eq!(value("operations", "registrations").as_deref(), Some("3"));
    assert_eq!(
        value("pii", "S2").as_deref(),
        Some(&*report.pii_detections.to_string())
    );
    let events: Vec<&Vec<String>> = records.iter().filter(|r| r[0] == "events").collect();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0][2], "S,1 \"quoted\"", "quoted field round trip");
    assert_eq!(events[2][2], "'=cmd", "formula guard");
    assert_eq!(events[0][3], "2023-11-14T22:13:20Z");

    // A period that starts after the events leaves none in it.
    config.start_date = Some(at(1_800_000_000));
    let later = r.generate_audit_report(&config);
    let records = parse_csv(&later.content);
    assert!(records.iter().all(|r| r[0] != "events"));
    Ok(())
}

#[test]
fn html_and_text_reports_are_escaped_and_complete() -> TestResult {
    let r = report_registry()?;
    let mut config = AuditReportConfig::new("<script>alert('x')</script> & co");
    config.format = AuditReportFormat::Html;
    config.include_events = true;
    let html = r.generate_audit_report(&config).export();
    assert!(!html.contains("<script>"));
    assert!(html.contains("&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt; &amp; co"));
    assert!(html.contains("S,1 &quot;quoted&quot;"));
    assert!(html.starts_with("<!DOCTYPE html>"));
    assert!(html.trim_end().ends_with("</html>"));

    config.format = AuditReportFormat::Text;
    let text = r.generate_audit_report(&config).export();
    assert!(text.contains("total_statutes: 3"));
    config.format = AuditReportFormat::Json;
    let json: serde_json::Value = serde_json::from_str(&r.generate_audit_report(&config).export())?;
    assert_eq!(json["total_statutes"], 3);
    Ok(())
}

// --- Dashboard --------------------------------------------------------------

#[test]
fn dashboard_counts_pii_retention_failures_and_sovereignty() -> TestResult {
    let mut r = report_registry()?;
    r.register(entry("S4", "Old", "x", "XX"))?;
    r.set_status("S4", StatuteStatus::Repealed)?;
    r.set_retention_policy(RetentionPolicy::new().add_rule(RetentionRule::ByStatus {
        status: StatuteStatus::Repealed,
        reason: "repealed".into(),
    }));
    let _ = r.update(
        "missing",
        Statute::new("missing", "x", Effect::new(EffectType::Grant, "x")),
    );
    let d = r.generate_compliance_dashboard(0.5);
    assert_eq!(d.total_statutes, 4);
    assert_eq!(d.statutes_with_pii, 1);
    assert_eq!(d.statutes_pending_retention, 1);
    assert_eq!(d.failed_operations, 1);
    assert_eq!(d.sovereignty_violations, 0);
    assert_eq!(d.generated_at, at(1_700_000_000));
    assert_eq!(r.count(), 4, "a dry run archives nothing");

    // Deployment in Japan: the German statute (EU) may not be held, the
    // statute of unknown jurisdiction XX neither.
    let config = DataSovereigntyConfig::new(GeographicRegion::Japan);
    let d = r.generate_compliance_dashboard_with(0.5, &config);
    assert_eq!(d.sovereignty_violations, 2);
    Ok(())
}

// --- Sovereignty ------------------------------------------------------------

#[test]
fn sovereignty_decisions_follow_residency() -> TestResult {
    let mut r = registry();
    r.register(entry("DE1", "a", "x", "DE"))?;
    r.register(entry("US1", "a", "x", "US-CA"))?;
    r.register(entry("JP1", "a", "x", "JP").with_metadata(RESIDENCY_METADATA_KEY, "EU"))?;
    r.register(entry("XX1", "a", "x", "Atlantis"))?;
    let config = DataSovereigntyConfig::new(GeographicRegion::US)
        .allow_region(GeographicRegion::UK)
        .allow_region(GeographicRegion::EU);
    let allowed =
        |id: &str, region: GeographicRegion| r.check_sovereignty_access(id, &region, &config);
    assert!(allowed("DE1", GeographicRegion::EU));
    assert!(allowed("DE1", GeographicRegion::UK), "EU to UK: adequacy");
    assert!(
        !allowed("DE1", GeographicRegion::US),
        "EU data does not go to the US"
    );
    assert!(allowed("US1", GeographicRegion::UK));
    assert!(
        !allowed("US1", GeographicRegion::Japan),
        "Japan is not served"
    );
    assert!(
        !allowed("JP1", GeographicRegion::Japan),
        "metadata residency wins: EU"
    );
    assert!(allowed("JP1", GeographicRegion::EU));
    assert!(!allowed("XX1", GeographicRegion::US), "unknown residency");
    assert!(!allowed("nope", GeographicRegion::US), "unknown statute");
    let strict = config.clone().with_strict_residency(true);
    assert!(!r.check_sovereignty_access("US1", &GeographicRegion::UK, &strict));
    assert!(r.check_sovereignty_access("US1", &GeographicRegion::US, &strict));
    let decision = r.sovereignty_decision("DE1", &GeographicRegion::US, &config);
    assert_eq!(decision.residency, Some(GeographicRegion::EU));
    assert!(decision.reason.contains("may not be transferred"));
    assert_eq!(region_for_jurisdiction("gb"), Some(GeographicRegion::UK));
    assert_eq!(region_for_jurisdiction("el"), Some(GeographicRegion::EU));
    assert_eq!(region_for_jurisdiction("SG"), Some(GeographicRegion::APAC));
    assert_eq!(region_for_jurisdiction("ZZ"), None);
    Ok(())
}

#[test]
fn public_types_keep_their_auto_traits() {
    fn check<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<SovereigntyDecision>();
    check::<OperationRecorder>();
    check::<crate::vector_search::HnswIndex>();
    check::<crate::DataLineage>();
    fn sendable<T: Send + Sync>() {}
    sendable::<StatuteRegistry>();
}

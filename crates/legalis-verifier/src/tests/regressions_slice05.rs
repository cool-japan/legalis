//! Regression tests for slice 05 of wave 3b-1: the report scheduler, the
//! jurisdiction rules, the incremental state and the advisory checks under
//! default features. Expected firing times were computed independently
//! (a minute-by-minute python scan of the cron fields).

use crate::checks::is_unchecked;
use crate::checks::principles::{PrincipleFinding, PrinciplePredicate};
use crate::report_scheduling::{fire_at_or_after, next_fire_after};
use crate::{
    CompositePrinciple, IncrementalState, JurisdictionalRuleSet, PrincipleCheck,
    PrincipleDefinition, PrincipleRegistry, ReportOutputFormat, ReportSchedule, ReportScheduler,
    StatuteVerifier, VerificationError, VerificationResult, standard_report_template,
};
use chrono::{DateTime, TimeZone, Utc};
use legalis_core::clock::FixedClock;
use legalis_core::recurrence::CronSchedule;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use std::collections::HashMap;
use std::sync::Arc;

fn grant(id: &str) -> Statute {
    Statute::new(id, id, Effect::new(EffectType::Grant, "benefit"))
}

fn utc(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, h, min, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::MIN_UTC)
}

/// A directory under the temporary directory, removed on drop.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "legalis-verifier-slice05-{tag}-{}",
            uuid::Uuid::new_v4()
        ));
        Self(dir)
    }
    fn path(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
    fn files(&self) -> Vec<String> {
        std::fs::read_dir(&self.0)
            .map(|it| {
                it.filter_map(Result::ok)
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ------------------------------------------------------------ scheduling

#[test]
fn cron_firings_match_an_independent_scan() -> Result<(), legalis_core::recurrence::RecurrenceError>
{
    let weekdays = CronSchedule::parse("*/15 9-17 * * 1-5")?;
    // 2026-01-02 is a Friday; 17:45 has passed, the weekend is skipped.
    assert_eq!(
        next_fire_after(&weekdays, utc(2026, 1, 2, 17, 50)),
        Some(utc(2026, 1, 5, 9, 0))
    );
    let leap = CronSchedule::parse("0 0 29 2 *")?;
    assert_eq!(
        next_fire_after(&leap, utc(2026, 3, 1, 0, 0)),
        Some(utc(2028, 2, 29, 0, 0))
    );
    // Both day fields restricted: the 1st, the 15th or a Monday.
    let either = CronSchedule::parse("30 6 1,15 * 1")?;
    assert_eq!(
        next_fire_after(&either, utc(2026, 1, 1, 7, 0)),
        Some(utc(2026, 1, 5, 6, 30))
    );
    let never = CronSchedule::parse("0 0 30 2 *")?;
    assert_eq!(next_fire_after(&never, utc(2026, 1, 1, 0, 0)), None);
    // A firing in the current minute counts for "at or after".
    let daily = CronSchedule::parse("0 0 * * *")?;
    let midnight_and_a_bit = utc(2026, 1, 2, 0, 0) + chrono::Duration::seconds(30);
    assert_eq!(
        fire_at_or_after(&daily, midnight_and_a_bit),
        Some(utc(2026, 1, 2, 0, 0))
    );
    assert_eq!(
        next_fire_after(&daily, midnight_and_a_bit),
        Some(utc(2026, 1, 3, 0, 0))
    );
    Ok(())
}

/// The old scheduler ran every enabled schedule on every call.
#[test]
fn a_daily_schedule_fires_once_per_day() {
    let dir = TempDir::new("daily");
    let clock = FixedClock::new(utc(2026, 1, 1, 10, 0));
    let mut scheduler = ReportScheduler::new();
    scheduler.add_schedule(
        ReportSchedule::new("daily", "Daily", standard_report_template())
            .with_cron("0 0 * * *")
            .with_output_directory(dir.path()),
    );
    let statutes = vec![grant("g")];
    let result = VerificationResult::pass();
    let run = |scheduler: &mut ReportScheduler| {
        scheduler
            .execute_due_schedules_at(&statutes, &result, &clock)
            .len()
    };
    // Armed at 10:00: the next firing is tomorrow at midnight.
    assert_eq!(run(&mut scheduler), 0);
    assert_eq!(
        scheduler.schedules[0].next_execution.as_deref(),
        Some(utc(2026, 1, 2, 0, 0).to_rfc3339().as_str())
    );
    clock.set(utc(2026, 1, 1, 23, 59));
    assert_eq!(run(&mut scheduler), 0);
    clock.set(utc(2026, 1, 2, 0, 0));
    assert_eq!(run(&mut scheduler), 1);
    assert_eq!(
        run(&mut scheduler),
        0,
        "the same minute does not fire twice"
    );
    clock.set(utc(2026, 1, 2, 0, 30));
    assert_eq!(run(&mut scheduler), 0);
    // Midnight of the 3rd was missed: one coalesced run at noon.
    clock.set(utc(2026, 1, 3, 12, 0));
    assert_eq!(run(&mut scheduler), 1);
    assert_eq!(
        scheduler.schedules[0].next_execution.as_deref(),
        Some(utc(2026, 1, 4, 0, 0).to_rfc3339().as_str())
    );
    assert_eq!(
        scheduler.schedules[0].last_execution.as_deref(),
        Some(utc(2026, 1, 3, 12, 0).to_rfc3339().as_str())
    );
    assert_eq!(scheduler.get_history().len(), 2);
    assert!(scheduler.get_history().iter().all(|r| r.success));
    assert_eq!(dir.files().len(), 2);
}

#[test]
fn unreadable_schedules_are_not_run() {
    let dir = TempDir::new("bad");
    let clock = FixedClock::new(utc(2026, 1, 1, 0, 0));
    let mut scheduler = ReportScheduler::new();
    scheduler.add_schedule(
        ReportSchedule::new("bad-cron", "Bad", standard_report_template())
            .with_cron("every day")
            .with_output_directory(dir.path()),
    );
    let mut corrupt = ReportSchedule::new("bad-next", "Bad", standard_report_template())
        .with_output_directory(dir.path());
    corrupt.next_execution = Some("yesterday".to_string());
    scheduler.add_schedule(corrupt);
    scheduler.add_schedule(
        ReportSchedule::new("off", "Off", standard_report_template())
            .with_output_directory(dir.path())
            .set_enabled(false),
    );
    let results = scheduler.execute_due_schedules_at(&[], &VerificationResult::pass(), &clock);
    assert_eq!(results.len(), 2);
    assert!(
        results
            .iter()
            .all(|r| !r.success && r.output_path.is_none())
    );
    assert!(
        results[0]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("expected 5 fields"))
    );
    assert!(
        results[1]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("next_execution"))
    );
    assert!(dir.files().is_empty());
}

/// The old code joined the schedule name into the path and wrote HTML
/// without escaping.
#[test]
fn a_schedule_name_cannot_leave_the_output_directory() {
    let dir = TempDir::new("name");
    let clock = FixedClock::new(utc(2026, 2, 3, 4, 5));
    let schedule = ReportSchedule::new("x", "../../escape <b>", standard_report_template())
        .with_output_directory(dir.path())
        .with_format(ReportOutputFormat::Html);
    let result = crate::report_scheduling::execute_scheduled_report_at(
        &schedule,
        &[grant("g")],
        &VerificationResult::pass(),
        &clock,
    );
    assert!(result.success, "{result:?}");
    assert_eq!(dir.files(), vec!["______escape__b__20260203_040500.html"]);
    assert_eq!(result.execution_time, utc(2026, 2, 3, 4, 5).to_rfc3339());
    let path = result.output_path.unwrap_or_default();
    let html = std::fs::read_to_string(path).unwrap_or_default();
    assert!(
        html.contains("<title>../../escape &lt;b&gt;</title>"),
        "{html}"
    );
}

/// A run whose report could not be written counted as executed, so the
/// report of that period was never produced.
#[test]
fn a_failed_run_stays_due() {
    let dir = TempDir::new("retry");
    // The output directory cannot be created below a regular file.
    let blocker = std::path::PathBuf::from(dir.path()).join("blocked");
    std::fs::create_dir_all(dir.path()).expect("dir");
    std::fs::write(&blocker, b"file").expect("file");
    let mut scheduler = ReportScheduler::new();
    scheduler.add_schedule(
        ReportSchedule::new("r", "Retry", standard_report_template())
            .with_cron("0 0 * * *")
            .with_output_directory(blocker.join("out").to_string_lossy().into_owned()),
    );
    let ok = VerificationResult::pass();
    let midnight = FixedClock::new(utc(2026, 1, 1, 0, 0));
    let runs = scheduler.execute_due_schedules_at(&[], &ok, &midnight);
    assert_eq!(runs.len(), 1);
    assert!(!runs[0].success);
    assert_eq!(
        scheduler
            .get_schedule("r")
            .and_then(|s| s.last_execution.clone()),
        None
    );
    std::fs::remove_file(&blocker).expect("unblock");
    let later = FixedClock::new(utc(2026, 1, 1, 0, 5));
    let runs = scheduler.execute_due_schedules_at(&[], &ok, &later);
    assert_eq!(runs.len(), 1, "the failed run is still due");
    assert!(runs[0].success, "{runs:?}");
    assert!(
        scheduler
            .execute_due_schedules_at(&[], &ok, &later)
            .is_empty()
    );
}

#[test]
fn recipients_are_not_reported_notified_without_a_mail_client() {
    use crate::notifications::{DeliveryStatus, NotificationDispatcher};
    let dir = TempDir::new("mail");
    let clock = FixedClock::new(utc(2026, 1, 1, 0, 0));
    let mut scheduler = ReportScheduler::new();
    scheduler.add_schedule(
        ReportSchedule::new("m", "Mailed", standard_report_template())
            .with_cron("0 0 * * *")
            .with_output_directory(dir.path())
            .with_recipient("ops@example.org"),
    );
    scheduler.add_schedule(
        ReportSchedule::new("quiet", "Quiet", standard_report_template())
            .with_cron("0 0 * * *")
            .with_output_directory(dir.path()),
    );
    let runs = scheduler.execute_due_schedules_at(&[], &VerificationResult::pass(), &clock);
    assert_eq!(runs.len(), 2);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    let Ok(runtime) = runtime else {
        panic!("no runtime");
    };
    let dispatcher = NotificationDispatcher::new();
    let report = runtime.block_on(scheduler.notify_recipients(&runs[0], &dispatcher, &clock));
    let Ok(report) = report else {
        panic!("{report:?}");
    };
    assert!(!report.all_delivered());
    assert!(matches!(
        report.outcomes[0].status,
        DeliveryStatus::Failed { .. }
    ));
    let quiet = runtime.block_on(scheduler.notify_recipients(&runs[1], &dispatcher, &clock));
    assert!(quiet.is_ok_and(|r| !r.triggered && r.outcomes.is_empty()));
}

#[cfg(feature = "notifications")]
#[test]
fn recipients_get_one_mail_through_smtp() -> Result<(), crate::error::VerifierError> {
    use crate::notifications::NotificationDispatcher;
    use legalis_net::smtp::{Mailbox, SmtpClient, SmtpTimeouts};
    use legalis_net::test_util::smtp::MockSmtpServer;
    let net = |e: legalis_net::NetError| crate::error::VerifierError::invalid_input(e.to_string());
    let dir = TempDir::new("smtp");
    let clock = FixedClock::new(utc(2026, 1, 1, 0, 0));
    let mut scheduler = ReportScheduler::new();
    scheduler.add_schedule(
        ReportSchedule::new("m", "Mailed", standard_report_template())
            .with_cron("0 0 * * *")
            .with_output_directory(dir.path())
            .with_recipient("ops@example.org")
            .with_recipient("legal@example.org"),
    );
    let runs = scheduler.execute_due_schedules_at(&[], &VerificationResult::pass(), &clock);
    let server = MockSmtpServer::builder().starttls().start().map_err(net)?;
    let mut builder = SmtpClient::builder("localhost", server.port())
        .timeouts(SmtpTimeouts::uniform(std::time::Duration::from_secs(5)));
    if let Some(tls) = server.tls_options() {
        builder = builder.tls_options(tls);
    }
    let client = builder.build().map_err(net)?;
    let dispatcher = NotificationDispatcher::new()
        .with_mail(client, Mailbox::new("verifier@example.com").map_err(net)?);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| crate::error::VerifierError::invalid_input(e.to_string()))?;
    let report = runtime.block_on(scheduler.notify_recipients(&runs[0], &dispatcher, &clock))?;
    assert!(report.all_delivered(), "{report:?}");
    let mails = server.messages();
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].rcpt_to().len(), 2);
    assert!(mails[0].data_text().contains("Mailed"));
    assert!(mails[0].data_text().contains("2026-01-01T00:00:00+00:00"));
    Ok(())
}

#[cfg(feature = "pdf")]
#[test]
fn pdf_schedules_write_a_pdf() {
    let dir = TempDir::new("pdf");
    let clock = FixedClock::new(utc(2026, 1, 1, 0, 0));
    let schedule = ReportSchedule::new("p", "Pdf", standard_report_template())
        .with_output_directory(dir.path())
        .with_format(ReportOutputFormat::Pdf);
    let result = crate::report_scheduling::execute_scheduled_report_at(
        &schedule,
        &[],
        &VerificationResult::pass(),
        &clock,
    );
    assert!(result.success, "{result:?}");
    let bytes = std::fs::read(result.output_path.unwrap_or_default()).unwrap_or_default();
    assert!(bytes.starts_with(b"%PDF-"));
}

// ------------------------------------------------------------ jurisdiction

fn registry_with(rule_set: JurisdictionalRuleSet) -> PrincipleRegistry {
    let mut registry = PrincipleRegistry::new();
    registry.add_jurisdiction(rule_set);
    registry
}

#[test]
fn an_unknown_jurisdiction_is_not_passed() {
    let registry = registry_with(JurisdictionalRuleSet::new("US", "United States"));
    let result = registry.verify_for_jurisdiction(&grant("g"), "FR");
    assert!(!result.passed);
    assert!(result.errors.iter().any(is_unchecked), "{result:?}");
    assert!(registry.verify_for_jurisdiction(&grant("g"), "US").passed);
}

#[test]
fn composites_over_missing_principles_are_not_passed() {
    let mut all = CompositePrinciple::new("all", "All");
    all.components = vec!["nowhere".to_string()];
    let empty = CompositePrinciple::new("empty", "Empty");
    for composite in [all, empty] {
        let registry =
            registry_with(JurisdictionalRuleSet::new("XX", "X").with_composite(composite));
        let result = registry.verify_for_jurisdiction(&grant("g"), "XX");
        assert!(!result.passed, "{result:?}");
        assert!(result.errors.iter().all(is_unchecked));
    }
}

#[test]
fn a_registered_predicate_decides_a_custom_principle() {
    let dignity = PrincipleDefinition::new("dignity", "Dignity", "Human dignity").with_check(
        PrincipleCheck::Custom {
            description: "dignity".to_string(),
        },
    );
    let registry = registry_with(JurisdictionalRuleSet::new("XX", "X").with_principle(dignity));
    let predicate: PrinciplePredicate = Arc::new(|s: &Statute| {
        if s.effect.effect_type == EffectType::Revoke {
            PrincipleFinding::Violates {
                reasons: vec!["revokes".to_string()],
            }
        } else {
            PrincipleFinding::Complies
        }
    });
    let predicates = HashMap::from([("dignity".to_string(), predicate)]);
    let ok = registry.verify_for_jurisdiction_report(&grant("g"), "XX", &predicates);
    assert!(ok.into_result().passed);
    let revoke = Statute::new("r", "r", Effect::new(EffectType::Revoke, "x"));
    let bad = registry
        .verify_for_jurisdiction_report(&revoke, "XX", &predicates)
        .into_result();
    assert!(matches!(
        bad.errors.as_slice(),
        [VerificationError::ConstitutionalConflict { principle, .. }] if principle == "Dignity"
    ));
    // Without the predicate the principle is not checked.
    assert!(!registry.verify_for_jurisdiction(&grant("g"), "XX").passed);
}

// ------------------------------------------------------------ incremental state

#[test]
fn incremental_state_sees_a_changed_constant_and_round_trips() -> Result<(), serde_json::Error> {
    let verifier = StatuteVerifier::new();
    let adult = grant("s").with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    let mut state = IncrementalState::new();
    assert!(
        verifier
            .verify_incremental(std::slice::from_ref(&adult), &mut state)
            .passed
    );
    assert!(!state.has_changed(&adult));
    let older = grant("s").with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21));
    assert!(state.has_changed(&older), "18 -> 21 has the same shape");
    let json = serde_json::to_string(&state)?;
    let back: IncrementalState = serde_json::from_str(&json)?;
    assert!(!back.has_changed(&adult));
    assert!(back.has_changed(&older));
    assert!(back.get_previous_result("s").is_some_and(|r| r.passed));
    Ok(())
}

// ------------------------------------------------------------ advisory checks

#[test]
fn unreachable_and_redundant_conditions_are_found_without_a_solver() {
    let verifier = StatuteVerifier::new();
    let statute = grant("u").with_precondition(Condition::Or(
        Box::new(Condition::And(
            Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 65)),
            Box::new(Condition::age(ComparisonOp::LessThan, 18)),
        )),
        Box::new(Condition::HasAttribute {
            key: "k".to_string(),
        }),
    ));
    let result = verifier.verify(&[statute]);
    assert!(
        result
            .warnings
            .iter()
            .any(|w| w.contains("Left branch of OR is always false")),
        "{result:?}"
    );
    let redundant = grant("r")
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 21))
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    let result = verifier.verify(&[redundant]);
    assert!(
        result
            .suggestions
            .iter()
            .any(|s| s.contains("precondition 2") && s.contains("redundant")),
        "{result:?}"
    );
    // An undecidable condition is not silently passed by either check.
    let pattern = grant("p")
        .with_precondition(Condition::Pattern {
            attribute: "name".to_string(),
            pattern: "^a.*z$".to_string(),
            negated: false,
        })
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
    let report = verifier.verify_single_report(&pattern);
    assert!(
        report
            .unchecked
            .iter()
            .any(|u| u.check == crate::checks::CheckKind::RedundantConditions)
    );
    assert!(
        report
            .unchecked
            .iter()
            .any(|u| u.check == crate::checks::CheckKind::UnreachableBranches)
    );
}

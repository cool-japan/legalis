//! Running report schedules when their cron expression says so.
//!
//! [`ReportScheduler::execute_due_schedules_at`] runs an enabled
//! [`ReportSchedule`] only when it is due:
//!
//! * the cron expression ([`ReportSchedule::cron_expression`]) is parsed by
//!   [`legalis_core::recurrence::CronSchedule`] (POSIX `crontab` with the
//!   Vixie / cronie extensions) and evaluated in **UTC**, to the minute;
//! * the next firing time is the stored [`ReportSchedule::next_execution`];
//!   without one it is the first firing after
//!   [`ReportSchedule::last_execution`]; a schedule that has never run and
//!   has no next time is armed: its next time becomes the first firing at or
//!   after the current minute;
//! * a schedule is due when its next firing time is at or before the clock's
//!   current time. Firings missed while nothing ran are coalesced into one
//!   run. After a run `last_execution` is the current time and
//!   `next_execution` the first firing after it (`None` for an expression
//!   that never fires again, such as `0 0 30 2 *`). A run that failed
//!   changes neither, so the schedule stays due and is tried again;
//! * a schedule whose cron expression, `next_execution` or `last_execution`
//!   cannot be read is not run; its result has `success: false` and says
//!   why.
//!
//! Recipients ([`ReportSchedule::recipients`]) are told about a run by
//! [`ReportScheduler::notify_recipients`] through a
//! [`NotificationDispatcher`] (e-mail over SMTP, feature `notifications`).
//! The scheduler itself sends nothing: a recipient counts as notified only
//! when the dispatcher's report says the mail was accepted.

use crate::error::VerifierError;
use crate::notifications::{NotificationDispatcher, NotificationReport};
use crate::{
    NotificationConfig, NotificationMessage, NotificationType, ReportOutputFormat, ReportSchedule,
    ReportScheduler, ScheduledReportResult, VerificationResult,
};
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone, Timelike, Utc};
use legalis_core::Statute;
use legalis_core::clock::Clock;
use legalis_core::recurrence::CronSchedule;

/// The longest file-name stem taken from a schedule name.
const MAX_FILE_STEM: usize = 100;

/// `at` with seconds and sub-seconds removed.
fn truncate_to_minute(at: DateTime<Utc>) -> Option<DateTime<Utc>> {
    at.with_second(0).and_then(|t| t.with_nanosecond(0))
}

/// The first minute at or after `start` (a whole minute) at which
/// `schedule` fires.
fn first_fire_from(schedule: &CronSchedule, start: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let start_date = start.date_naive();
    let start_minute = start.hour() * 60 + start.minute();
    let mut from_date = start_date;
    // At most two days are scanned: the start day (from the start minute)
    // and, when nothing fires on it after the start minute, the next firing
    // day from midnight (on which some minute always fires).
    for _ in 0..2 {
        let day = schedule.first_on_or_after(from_date)?;
        let first_minute = if day == start_date { start_minute } else { 0 };
        if let Some(found) = first_minute_on(schedule, day, first_minute) {
            return Some(found);
        }
        from_date = day.succ_opt()?;
    }
    None
}

/// The first minute of `day` from `first_minute` (minutes after midnight)
/// at which `schedule` fires.
fn first_minute_on(
    schedule: &CronSchedule,
    day: NaiveDate,
    first_minute: u32,
) -> Option<DateTime<Utc>> {
    (first_minute..24 * 60).find_map(|m| {
        let time = NaiveTime::from_hms_opt(m / 60, m % 60, 0)?;
        let at = day.and_time(time);
        schedule.fires_at(at).then(|| Utc.from_utc_datetime(&at))
    })
}

/// The first firing of `schedule` strictly after `after` (UTC, to the
/// minute), or `None` when it never fires again.
#[must_use]
pub fn next_fire_after(schedule: &CronSchedule, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let start = truncate_to_minute(after)?.checked_add_signed(Duration::minutes(1))?;
    first_fire_from(schedule, start)
}

/// The first firing of `schedule` at or after `at` (UTC, to the minute: a
/// firing in the minute of `at` counts).
#[must_use]
pub fn fire_at_or_after(schedule: &CronSchedule, at: DateTime<Utc>) -> Option<DateTime<Utc>> {
    first_fire_from(schedule, truncate_to_minute(at)?)
}

fn parse_time(field: &str, value: &str) -> Result<DateTime<Utc>, String> {
    DateTime::parse_from_rfc3339(value)
        .map(|t| t.with_timezone(&Utc))
        .map_err(|e| format!("{field} {value:?} is not an RFC 3339 time: {e}"))
}

fn failure(schedule: &ReportSchedule, now: DateTime<Utc>, error: String) -> ScheduledReportResult {
    ScheduledReportResult {
        schedule_id: schedule.id.clone(),
        execution_time: now.to_rfc3339(),
        success: false,
        output_path: None,
        error: Some(error),
        file_size_bytes: None,
    }
}

/// The file-name stem for a schedule name: letters, digits, `-` and `_`
/// only (everything else, path separators and dots included, becomes `_`),
/// at most [`MAX_FILE_STEM`] characters, `report` when nothing is left.
fn file_stem(name: &str) -> String {
    let stem: String = name
        .chars()
        .take(MAX_FILE_STEM)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if stem.chars().all(|c| c == '_') {
        "report".to_string()
    } else {
        stem
    }
}

/// Generates the report of `schedule` and writes it into its output
/// directory. The file name and `execution_time` come from `clock`; the
/// report body is produced by [`crate::generate_custom_report`] (and, for
/// PDF, [`crate::generate_pdf_report`]), whose own date lines read the
/// system clock.
///
/// The file name is the schedule name reduced to letters, digits, `-` and
/// `_`, followed by the UTC time (`%Y%m%d_%H%M%S`), so a name can never
/// leave the output directory. HTML output escapes the report text. PDF
/// output (feature `pdf`) is the PDF rendering of the verification result
/// ([`crate::generate_pdf_report`]) titled with the schedule name; the
/// template's sections are not part of it.
#[must_use]
pub fn execute_scheduled_report_at(
    schedule: &ReportSchedule,
    statutes: &[Statute],
    result: &VerificationResult,
    clock: &dyn Clock,
) -> ScheduledReportResult {
    let now = clock.now();
    let execution_time = now.to_rfc3339();
    let report_content = crate::generate_custom_report(&schedule.template, statutes, result);
    let extension = match schedule.output_format {
        ReportOutputFormat::Markdown => "md",
        ReportOutputFormat::Html => "html",
        ReportOutputFormat::Json => "json",
        #[cfg(feature = "pdf")]
        ReportOutputFormat::Pdf => "pdf",
    };
    let filename = format!(
        "{}_{}.{}",
        file_stem(&schedule.name),
        now.format("%Y%m%d_%H%M%S"),
        extension
    );
    let output_path = std::path::Path::new(&schedule.output_directory).join(filename);
    let bytes: Vec<u8> = match schedule.output_format {
        ReportOutputFormat::Markdown => report_content.into_bytes(),
        ReportOutputFormat::Html => format!(
            "<!DOCTYPE html>\n<html>\n<head><title>{}</title></head>\n<body>\n<pre>{}</pre>\n</body>\n</html>",
            crate::functions::html_escape(&schedule.name),
            crate::functions::html_escape(&report_content)
        )
        .into_bytes(),
        ReportOutputFormat::Json => serde_json::json!({
            "schedule_id": schedule.id,
            "generation_time": execution_time,
            "report_content": report_content,
            "statute_count": statutes.len(),
            "has_errors": !result.errors.is_empty(),
            "error_count": result.errors.len(),
            "warning_count": result.warnings.len(),
        })
        .to_string()
        .into_bytes(),
        #[cfg(feature = "pdf")]
        ReportOutputFormat::Pdf => match crate::generate_pdf_report(result, &schedule.name) {
            Ok(pdf) => pdf,
            Err(e) => return failure(schedule, now, format!("Failed to render the PDF: {e}")),
        },
    };
    if let Err(e) = std::fs::create_dir_all(&schedule.output_directory) {
        return failure(
            schedule,
            now,
            format!("Failed to create output directory: {e}"),
        );
    }
    if let Err(e) = std::fs::write(&output_path, &bytes) {
        return failure(schedule, now, format!("Failed to write report file: {e}"));
    }
    ScheduledReportResult {
        schedule_id: schedule.id.clone(),
        execution_time,
        success: true,
        output_path: Some(output_path.to_string_lossy().into_owned()),
        error: None,
        file_size_bytes: std::fs::metadata(&output_path).ok().map(|m| m.len()),
    }
}

/// When `schedule` fires next, as far as its stored state says (see the
/// [module documentation](self)). `Ok(None)`: it never fires again.
fn next_due(
    schedule: &mut ReportSchedule,
    cron: &CronSchedule,
    now: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, String> {
    if let Some(next) = &schedule.next_execution {
        return parse_time("next_execution", next).map(Some);
    }
    if let Some(last) = &schedule.last_execution {
        let last = parse_time("last_execution", last)?;
        return Ok(next_fire_after(cron, last));
    }
    // Never run: arm the schedule at the current minute.
    let next = fire_at_or_after(cron, now);
    schedule.next_execution = next.map(|t| t.to_rfc3339());
    Ok(next)
}

impl ReportScheduler {
    /// Runs every enabled schedule that is due at `clock`'s current time
    /// (see the [module documentation](crate::report_scheduling)) and
    /// updates its `last_execution` / `next_execution`. A run that failed
    /// updates neither: the schedule stays due and the next call tries it
    /// again. Returns the result
    /// of every schedule that ran or could not be read; they are also
    /// appended to the history.
    pub fn execute_due_schedules_at(
        &mut self,
        statutes: &[Statute],
        result: &VerificationResult,
        clock: &dyn Clock,
    ) -> Vec<ScheduledReportResult> {
        let now = clock.now();
        let mut results = Vec::new();
        for schedule in self.schedules.iter_mut().filter(|s| s.enabled) {
            let cron = match CronSchedule::parse(&schedule.cron_expression) {
                Ok(cron) => cron,
                Err(e) => {
                    results.push(failure(
                        schedule,
                        now,
                        format!("the schedule was not run: {e}"),
                    ));
                    continue;
                }
            };
            match next_due(schedule, &cron, now) {
                Err(e) => results.push(failure(
                    schedule,
                    now,
                    format!("the schedule was not run: {e}"),
                )),
                Ok(Some(next)) if next <= now => {
                    let run = execute_scheduled_report_at(schedule, statutes, result, clock);
                    if run.success {
                        schedule.last_execution = Some(now.to_rfc3339());
                        schedule.next_execution =
                            next_fire_after(&cron, now).map(|t| t.to_rfc3339());
                    }
                    results.push(run);
                }
                Ok(_) => {}
            }
        }
        self.history.extend(results.iter().cloned());
        results
    }

    /// Tells the recipients of the schedule that produced `run` about it:
    /// one e-mail to all of them through `dispatcher`, stamped with
    /// `clock`'s time. The report says, per channel, whether the SMTP
    /// server accepted the mail; without recipients nothing is sent and the
    /// report is not triggered.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when no schedule has the id of
    /// `run`.
    pub async fn notify_recipients(
        &self,
        run: &ScheduledReportResult,
        dispatcher: &NotificationDispatcher,
        clock: &dyn Clock,
    ) -> Result<NotificationReport, VerifierError> {
        let schedule = self.get_schedule(&run.schedule_id).ok_or_else(|| {
            VerifierError::invalid_input(format!("no schedule has the id {:?}", run.schedule_id))
        })?;
        let (kind, title, text) = if run.success {
            (
                NotificationType::Success,
                format!("Scheduled report {:?} generated", schedule.name),
                format!(
                    "The report of schedule {:?} was written to {} at {}.",
                    schedule.id,
                    run.output_path.as_deref().unwrap_or("(no path)"),
                    run.execution_time
                ),
            )
        } else {
            (
                NotificationType::Error,
                format!("Scheduled report {:?} failed", schedule.name),
                format!(
                    "The report of schedule {:?} was not generated at {}: {}",
                    schedule.id,
                    run.execution_time,
                    run.error.as_deref().unwrap_or("unknown error")
                ),
            )
        };
        let mut config = NotificationConfig::new();
        config.trigger_on = vec![NotificationType::Success, NotificationType::Error];
        config.include_details = false;
        if !schedule.recipients.is_empty() {
            config = config.with_email(schedule.recipients.clone(), title.clone());
        } else {
            config.trigger_on.clear();
        }
        let mut message = NotificationMessage::new(kind, title, text);
        message.timestamp = clock.now().to_rfc3339();
        Ok(dispatcher.dispatch(&config, &message).await)
    }
}

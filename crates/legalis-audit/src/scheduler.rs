//! Scheduled report generation for audit trails.
//!
//! This module provides functionality for scheduling periodic audit reports.

use crate::export;
use crate::timespan::{after, before, days, hours};
use crate::{AuditError, AuditRecord, AuditResult, AuditTrail};
use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use uuid::Uuid;

/// Schedule frequency for report generation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ScheduleFrequency {
    /// Daily at specified hour (UTC)
    Daily { hour: u32 },
    /// Weekly on specified day (0-6, Sunday-Saturday) and hour
    Weekly { day: u32, hour: u32 },
    /// Monthly on specified day of month and hour
    Monthly { day: u32, hour: u32 },
    /// Custom interval in seconds
    Interval { seconds: u64 },
}

impl ScheduleFrequency {
    /// Calculate the next scheduled time from a given reference time.
    ///
    /// Never panics: an hour above 23 counts as 23, a weekday is taken
    /// modulo 7, a day of the month below 1 or above 28 counts as 1 or 28
    /// (every month has it), and a result beyond the calendar saturates at
    /// [`DateTime::<Utc>::MAX_UTC`]. [`ScheduleFrequency::try_next_run`]
    /// refuses such settings instead.
    pub fn next_run(&self, from: DateTime<Utc>) -> DateTime<Utc> {
        match self {
            ScheduleFrequency::Daily { hour } => {
                let next = at_hour(from.date_naive(), *hour);
                if next <= from {
                    after(next, Duration::days(1))
                } else {
                    next
                }
            }
            ScheduleFrequency::Weekly { day, hour } => {
                let current = from.weekday().num_days_from_sunday();
                let wait = (day % 7 + 7 - current) % 7;
                let next = after(
                    at_hour(from.date_naive(), *hour),
                    Duration::days(i64::from(wait)),
                );
                if next <= from {
                    after(next, Duration::days(7))
                } else {
                    next
                }
            }
            ScheduleFrequency::Monthly { day, hour } => {
                let day = (*day).clamp(1, 28);
                let this_month = from
                    .date_naive()
                    .with_day(day)
                    .unwrap_or_else(|| from.date_naive());
                let next = at_hour(this_month, *hour);
                if next > from {
                    return next;
                }
                match this_month.checked_add_months(chrono::Months::new(1)) {
                    Some(date) => at_hour(date, *hour),
                    None => DateTime::<Utc>::MAX_UTC,
                }
            }
            ScheduleFrequency::Interval { seconds } => {
                let seconds = i64::try_from(*seconds).unwrap_or(i64::MAX);
                after(from, crate::timespan::seconds(seconds))
            }
        }
    }

    /// [`ScheduleFrequency::next_run`] for a valid schedule only.
    /// [`ReportScheduler::generate_report`] uses this.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an hour above 23, a weekday above
    /// 6, a day of the month outside 1 to 31 (29 to 31 run on the 28th), an
    /// interval of zero seconds (it would always be due), or a next run that
    /// is beyond the calendar.
    pub fn try_next_run(&self, from: DateTime<Utc>) -> AuditResult<DateTime<Utc>> {
        let invalid = |what: String| Err(AuditError::InvalidRecord(format!("schedule: {what}")));
        match self {
            ScheduleFrequency::Daily { hour }
            | ScheduleFrequency::Weekly { hour, .. }
            | ScheduleFrequency::Monthly { hour, .. }
                if *hour > 23 =>
            {
                return invalid(format!("hour {hour} is not 0 to 23"));
            }
            ScheduleFrequency::Weekly { day, .. } if *day > 6 => {
                return invalid(format!("weekday {day} is not 0 to 6"));
            }
            ScheduleFrequency::Monthly { day, .. } if !(1..=31).contains(day) => {
                return invalid(format!("day of the month {day} is not 1 to 31"));
            }
            ScheduleFrequency::Interval { seconds: 0 } => {
                return invalid("an interval of zero seconds is always due".to_string());
            }
            _ => {}
        }
        let next = self.next_run(from);
        if next <= from || next == DateTime::<Utc>::MAX_UTC {
            return invalid("the next run is beyond the calendar".to_string());
        }
        Ok(next)
    }
}

/// `date` at `hour` o'clock UTC; an hour above 23 counts as 23.
fn at_hour(date: NaiveDate, hour: u32) -> DateTime<Utc> {
    date.and_hms_opt(hour.min(23), 0, 0)
        .unwrap_or_default()
        .and_utc()
}

/// Report format for scheduled reports.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ReportFormat {
    /// CSV format
    Csv,
    /// JSON format
    Json,
    /// JSON-LD format
    JsonLd,
    /// Excel format
    Excel,
    /// PDF format (requires the `pdf` cargo feature; without it
    /// [`ReportScheduler::generate_report`] returns
    /// [`AuditError::ExportError`])
    Pdf,
    /// HTML format
    Html,
}

/// Report scope defines what data to include in the report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ReportScope {
    /// All records
    All,
    /// Records from last N days
    LastDays(i64),
    /// Records from last N hours
    LastHours(i64),
    /// Records since last report
    SinceLastReport,
    /// Custom time range
    TimeRange {
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    },
}

/// Configuration for a scheduled report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduledReportConfig {
    /// Unique identifier for this schedule
    pub id: Uuid,
    /// Name of the scheduled report
    pub name: String,
    /// Description
    pub description: Option<String>,
    /// Schedule frequency
    pub frequency: ScheduleFrequency,
    /// Report format
    pub format: ReportFormat,
    /// Report scope
    pub scope: ReportScope,
    /// Output directory for generated reports
    pub output_dir: PathBuf,
    /// Whether to include compliance summary
    pub include_compliance: bool,
    /// Whether to include analysis
    pub include_analysis: bool,
    /// Custom report title
    pub title: Option<String>,
    /// Whether this schedule is active
    pub enabled: bool,
    /// Next scheduled run time
    pub next_run: DateTime<Utc>,
    /// Last run time (if any)
    pub last_run: Option<DateTime<Utc>>,
    /// Custom metadata
    pub metadata: HashMap<String, String>,
}

impl ScheduledReportConfig {
    /// Creates a new scheduled report configuration.
    pub fn new(
        name: String,
        frequency: ScheduleFrequency,
        format: ReportFormat,
        output_dir: PathBuf,
    ) -> Self {
        let next_run = frequency.next_run(Utc::now());
        Self {
            id: Uuid::new_v4(),
            name,
            description: None,
            frequency,
            format,
            scope: ReportScope::All,
            output_dir,
            include_compliance: true,
            include_analysis: true,
            title: None,
            enabled: true,
            next_run,
            last_run: None,
            metadata: HashMap::new(),
        }
    }

    /// Sets the report scope.
    pub fn with_scope(mut self, scope: ReportScope) -> Self {
        self.scope = scope;
        self
    }

    /// Sets the description.
    pub fn with_description(mut self, description: String) -> Self {
        self.description = Some(description);
        self
    }

    /// Sets the custom title.
    pub fn with_title(mut self, title: String) -> Self {
        self.title = Some(title);
        self
    }

    /// Sets whether to include compliance summary.
    pub fn with_compliance(mut self, include: bool) -> Self {
        self.include_compliance = include;
        self
    }

    /// Sets whether to include analysis.
    pub fn with_analysis(mut self, include: bool) -> Self {
        self.include_analysis = include;
        self
    }

    /// Checks if this report is due to run.
    pub fn is_due(&self) -> bool {
        self.enabled && Utc::now() >= self.next_run
    }

    /// Whether the scope of this schedule selects `record` at time `now`.
    fn selects(&self, record: &AuditRecord, now: DateTime<Utc>) -> bool {
        match &self.scope {
            ReportScope::All => true,
            ReportScope::LastDays(n) => record.timestamp >= before(now, days(*n)),
            ReportScope::LastHours(n) => record.timestamp >= before(now, hours(*n)),
            ReportScope::SinceLastReport => self.last_run.is_none_or(|t| record.timestamp > t),
            ReportScope::TimeRange { start, end } => (*start..=*end).contains(&record.timestamp),
        }
    }

    /// Updates the schedule after a run.
    pub fn mark_completed(&mut self) {
        self.last_run = Some(Utc::now());
        self.next_run = self.frequency.next_run(Utc::now());
    }
}

/// Scheduler for managing scheduled reports.
pub struct ReportScheduler {
    schedules: Vec<ScheduledReportConfig>,
}

impl ReportScheduler {
    /// Creates a new report scheduler.
    pub fn new() -> Self {
        Self {
            schedules: Vec::new(),
        }
    }

    /// Adds a new scheduled report.
    pub fn add_schedule(&mut self, config: ScheduledReportConfig) {
        self.schedules.push(config);
    }

    /// Removes a scheduled report by ID.
    pub fn remove_schedule(&mut self, id: Uuid) -> bool {
        if let Some(pos) = self.schedules.iter().position(|s| s.id == id) {
            self.schedules.remove(pos);
            true
        } else {
            false
        }
    }

    /// Gets a scheduled report by ID.
    pub fn get_schedule(&self, id: Uuid) -> Option<&ScheduledReportConfig> {
        self.schedules.iter().find(|s| s.id == id)
    }

    /// Gets a mutable scheduled report by ID.
    pub fn get_schedule_mut(&mut self, id: Uuid) -> Option<&mut ScheduledReportConfig> {
        self.schedules.iter_mut().find(|s| s.id == id)
    }

    /// Lists all scheduled reports.
    pub fn list_schedules(&self) -> &[ScheduledReportConfig] {
        &self.schedules
    }

    /// Checks for due reports and returns their IDs.
    pub fn check_due_reports(&self) -> Vec<Uuid> {
        self.schedules
            .iter()
            .filter(|s| s.is_due())
            .map(|s| s.id)
            .collect()
    }

    /// Generates a scheduled report over the records its
    /// [`ReportScope`] selects ([`ReportScope::SinceLastReport`]: every
    /// record after [`ScheduledReportConfig::last_run`], or all of them the
    /// first time).
    ///
    /// The file is a direct child of the output directory, named
    /// `<name>_<time>.<extension>`. Characters of the schedule name outside
    /// `[A-Za-z0-9._-]` are written as `%XX`.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an unknown or disabled schedule, an
    /// invalid frequency ([`ScheduleFrequency::try_next_run`]), or a name
    /// that is empty or consists of dots (nothing is written then); export
    /// and I/O errors.
    pub fn generate_report(
        &mut self,
        schedule_id: Uuid,
        trail: &AuditTrail,
    ) -> AuditResult<PathBuf> {
        self.generate_report_at(schedule_id, trail, Utc::now())
    }

    /// [`ReportScheduler::generate_report`] at time `now` instead of the
    /// wall clock.
    ///
    /// # Errors
    ///
    /// As [`ReportScheduler::generate_report`].
    pub fn generate_report_at(
        &mut self,
        schedule_id: Uuid,
        trail: &AuditTrail,
        now: DateTime<Utc>,
    ) -> AuditResult<PathBuf> {
        let schedule = self.get_schedule_mut(schedule_id).ok_or_else(|| {
            AuditError::InvalidRecord(format!("Schedule not found: {}", schedule_id))
        })?;

        if !schedule.enabled {
            return Err(AuditError::InvalidRecord(format!(
                "Schedule is disabled: {}",
                schedule_id
            )));
        }
        let next_run = schedule.frequency.try_next_run(now)?;

        // Determine output filename
        let timestamp = now.format("%Y%m%d_%H%M%S");
        let ext = match &schedule.format {
            ReportFormat::Csv => "csv",
            ReportFormat::Json => "json",
            ReportFormat::JsonLd => "jsonld",
            ReportFormat::Excel => "xlsx",
            ReportFormat::Pdf => "pdf",
            ReportFormat::Html => "html",
        };
        let stem = crate::text::file_stem(&schedule.name, &schedule.id.to_string())?;
        let output_path = schedule
            .output_dir
            .join(format!("{stem}_{timestamp}.{ext}"));
        if output_path.parent() != Some(schedule.output_dir.as_path()) {
            return Err(AuditError::InvalidRecord(format!(
                "the report name {stem} leaves the output directory"
            )));
        }

        let mut records = trail.all_records()?;
        let total = records.len();
        records.retain(|r| schedule.selects(r, now));
        // The integrity statement is about the whole trail; the figures are
        // about the selected records.
        let summary = |records: &[AuditRecord]| -> AuditResult<crate::ComplianceReport> {
            if records.len() == total {
                return trail.generate_report();
            }
            Ok(crate::ComplianceReport::of_records(
                records,
                trail.verify_integrity().is_ok(),
                now,
            ))
        };

        // Create output directory if it doesn't exist
        std::fs::create_dir_all(&schedule.output_dir)?;

        // Generate the report based on format
        let title = schedule
            .title
            .clone()
            .unwrap_or_else(|| format!("{} - {}", schedule.name, timestamp));

        match &schedule.format {
            ReportFormat::Csv => {
                let mut file = std::fs::File::create(&output_path)?;
                export::to_csv(&records, &mut file)?;
            }
            ReportFormat::Json => {
                let json = export::to_json(&records)?;
                std::fs::write(&output_path, serde_json::to_string_pretty(&json)?)?;
            }
            ReportFormat::JsonLd => {
                let jsonld = export::to_jsonld(&records)?;
                std::fs::write(&output_path, serde_json::to_string_pretty(&jsonld)?)?;
            }
            ReportFormat::Excel => {
                export::to_excel(&records, &output_path)?;
            }
            ReportFormat::Pdf => {
                export::to_pdf(&records, &summary(&records)?, &output_path, &title)?;
            }
            ReportFormat::Html => {
                let html = export::to_html(&records, &summary(&records)?, &title)?;
                std::fs::write(&output_path, html)?;
            }
        }

        // Mark schedule as completed
        schedule.last_run = Some(now);
        schedule.next_run = next_run;

        tracing::info!(
            "Generated scheduled report: {} -> {:?}",
            schedule.name,
            output_path
        );

        Ok(output_path)
    }

    /// Runs all due reports.
    pub fn run_due_reports(&mut self, trail: &AuditTrail) -> Vec<AuditResult<PathBuf>> {
        let due_ids = self.check_due_reports();
        due_ids
            .into_iter()
            .map(|id| self.generate_report(id, trail))
            .collect()
    }
}

impl Default for ReportScheduler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use chrono::Timelike;
    use std::collections::HashMap;

    #[test]
    fn test_schedule_frequency_daily() {
        let freq = ScheduleFrequency::Daily { hour: 14 };
        let now = Utc::now();
        let next = freq.next_run(now);
        assert!(next > now);
        assert_eq!(next.hour(), 14);
        assert_eq!(next.minute(), 0);
    }

    #[test]
    fn test_schedule_frequency_interval() {
        let freq = ScheduleFrequency::Interval { seconds: 3600 };
        let now = Utc::now();
        let next = freq.next_run(now);
        assert_eq!((next - now).num_seconds(), 3600);
    }

    #[test]
    fn test_scheduled_report_config() {
        let reports_dir = tempfile::tempdir().expect("tempdir");
        let config = ScheduledReportConfig::new(
            "Daily Audit Report".to_string(),
            ScheduleFrequency::Daily { hour: 9 },
            ReportFormat::Pdf,
            reports_dir.path().to_path_buf(),
        )
        .with_description("Daily compliance report".to_string())
        .with_scope(ReportScope::LastDays(1));

        assert_eq!(config.name, "Daily Audit Report");
        assert!(config.enabled);
        assert!(config.include_compliance);
    }

    #[test]
    fn test_report_scheduler() {
        let reports_dir = tempfile::tempdir().expect("tempdir");
        let mut scheduler = ReportScheduler::new();
        let config = ScheduledReportConfig::new(
            "Test Report".to_string(),
            ScheduleFrequency::Interval { seconds: 60 },
            ReportFormat::Json,
            reports_dir.path().to_path_buf(),
        );
        let id = config.id;

        scheduler.add_schedule(config);
        assert_eq!(scheduler.list_schedules().len(), 1);

        let schedule = scheduler.get_schedule(id).unwrap();
        assert_eq!(schedule.name, "Test Report");

        scheduler.remove_schedule(id);
        assert_eq!(scheduler.list_schedules().len(), 0);
    }

    #[test]
    fn test_is_due() {
        let reports_dir = tempfile::tempdir().expect("tempdir");
        let mut config = ScheduledReportConfig::new(
            "Test Report".to_string(),
            ScheduleFrequency::Interval { seconds: 1 },
            ReportFormat::Json,
            reports_dir.path().to_path_buf(),
        );
        config.next_run = Utc::now() - Duration::seconds(10);
        assert!(config.is_due());

        config.next_run = Utc::now() + Duration::seconds(3600);
        assert!(!config.is_due());
    }

    #[test]
    fn test_mark_completed() {
        let reports_dir = tempfile::tempdir().expect("tempdir");
        let mut config = ScheduledReportConfig::new(
            "Test Report".to_string(),
            ScheduleFrequency::Interval { seconds: 60 },
            ReportFormat::Json,
            reports_dir.path().to_path_buf(),
        );
        let original_next = config.next_run;
        config.mark_completed();
        assert!(config.last_run.is_some());
        assert!(config.next_run > original_next);
    }

    #[test]
    fn test_generate_scheduled_report() {
        use tempfile::tempdir;

        let temp_dir = tempdir().unwrap();
        let mut trail = AuditTrail::new();

        // Add some test records
        for i in 0..3 {
            let record = AuditRecord::new(
                EventType::AutomaticDecision,
                Actor::System {
                    component: "test".to_string(),
                },
                format!("statute-{}", i),
                Uuid::new_v4(),
                DecisionContext::default(),
                DecisionResult::Deterministic {
                    effect_applied: "test".to_string(),
                    parameters: HashMap::new(),
                },
                None,
            );
            trail.record(record).unwrap();
        }

        let mut scheduler = ReportScheduler::new();
        let config = ScheduledReportConfig::new(
            "test_report".to_string(),
            ScheduleFrequency::Daily { hour: 9 },
            ReportFormat::Json,
            temp_dir.path().to_path_buf(),
        );
        let id = config.id;
        scheduler.add_schedule(config);

        // Force the schedule to be due
        scheduler.get_schedule_mut(id).unwrap().next_run = Utc::now() - Duration::seconds(1);

        let result = scheduler.generate_report(id, &trail);
        assert!(result.is_ok());

        let output_path = result.unwrap();
        assert!(output_path.exists());
        assert!(output_path.extension().unwrap() == "json");
    }
}

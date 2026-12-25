//! Regulatory Automation for audit compliance.
//!
//! This module provides automated compliance reporting, regulatory submission APIs,
//! multi-regulation tracking, compliance dashboards, and deadline management.

pub mod automated_reporting;
pub mod compliance_dashboard;
pub mod deadline_manager;
pub mod multi_regulation;
pub mod submission_api;

pub use automated_reporting::{AutomatedReporter, ComplianceReportSchedule, ReportTemplate};
pub use compliance_dashboard::{ComplianceDashboard, DashboardMetrics, RegulationStatus};
pub use deadline_manager::{
    Deadline, DeadlineManager, DeadlineNotification, DeadlineStatus, ReminderConfig,
};
pub use multi_regulation::{MultiRegulationTracker, RegulationCompliance, RegulationType};
pub use submission_api::{RegulatorySubmission, SubmissionApi, SubmissionFormat, SubmissionStatus};

/// Reads a rate that is NaN ("not measured"), which JSON writes as `null`.
fn rate_or_null<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    <Option<f64> as serde::Deserialize>::deserialize(deserializer).map(|r| r.unwrap_or(f64::NAN))
}

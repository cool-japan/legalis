//! Regulatory submission APIs.
//!
//! [`SubmissionApi`] prepares compliance reports for regulators in XBRL,
//! XML, JSON or CSV, checks them against an endpoint profile (accepted
//! formats, required metadata fields), delivers them through a
//! [`SubmissionTransport`] and tracks the regulator's acknowledgement.
//!
//! * The built-in profiles (`sec-edgar`, `gdpr-dpa`, `hhs-ocr`) carry the
//!   formats and fields those regulators ask for but no URL: none of these
//!   regulators offers a public filing API this crate implements (EDGAR,
//!   for example, takes filings through EDGARLink with filer credentials).
//!   Give an endpoint its gateway URL with [`SubmissionApi::register_endpoint`].
//! * Without a transport ([`SubmissionApi::with_transport`]),
//!   [`SubmissionApi::submit`] fails with a "not configured" error
//!   ([`crate::AuditError::is_not_configured`]); nothing is marked as
//!   submitted.
//! * A submission is `Submitted` once the receiving system has issued a
//!   receipt (its receipt number, not one made up here), `Confirmed` only
//!   when the regulator reports it accepted
//!   ([`SubmissionApi::confirm_submission`], [`SubmissionApi::check_status`]),
//!   and `Rejected` when the regulator says so.
//! * XBRL content is an XBRL 2.1 instance over the bundled taxonomy
//!   ([`xbrl`]); its reporting entity comes from the metadata given to
//!   [`SubmissionApi::create_submission_with_metadata`].

pub mod transport;
pub mod xbrl;

#[cfg(test)]
mod tests_net;
#[cfg(test)]
mod tests_xbrl;

pub use transport::{
    AcknowledgementStatus, RegulatorReceipt, SubmissionTransport, is_valid_receipt_number,
};
#[cfg(feature = "net")]
pub use transport::{HttpSubmissionTransport, SubmissionCredentials};

use crate::{AuditError, AuditRecord, AuditResult, ComplianceReport};
use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Prefix of the metadata keys this API writes itself (receipt number,
/// endpoint, regulator message); callers cannot set them and they are not
/// sent to the regulator.
pub const RESERVED_METADATA_PREFIX: &str = "legalis.";

/// Metadata key of the receipt number issued by the receiving system.
pub const RECEIPT_NUMBER_KEY: &str = "legalis.receipt_number";
/// Metadata key of the endpoint a submission was delivered to.
pub const SUBMITTED_TO_KEY: &str = "legalis.endpoint";
/// Metadata key of the last message of the receiving system.
pub const REGULATOR_MESSAGE_KEY: &str = "legalis.regulator_message";

/// Metadata keys that name the XBRL reporting entity; they are fixed when
/// the content is created.
const XBRL_ENTITY_KEYS: [&str; 4] = [
    xbrl::METADATA_CIK,
    xbrl::METADATA_LEI,
    xbrl::METADATA_ENTITY_IDENTIFIER,
    xbrl::METADATA_ENTITY_SCHEME,
];

/// Regulatory submission API
pub struct SubmissionApi {
    submissions: HashMap<Uuid, RegulatorySubmission>,
    endpoints: HashMap<String, SubmissionEndpoint>,
    transport: Option<Arc<dyn SubmissionTransport>>,
    clock: Arc<dyn Clock>,
}

impl SubmissionApi {
    /// Create a new submission API with the built-in endpoint profiles (no
    /// URLs) and no transport.
    pub fn new() -> Self {
        Self {
            submissions: HashMap::new(),
            endpoints: Self::default_endpoints(),
            transport: None,
            clock: Arc::new(SystemClock),
        }
    }

    /// Delivers submissions through `transport`.
    #[must_use]
    pub fn with_transport(mut self, transport: Arc<dyn SubmissionTransport>) -> Self {
        self.transport = Some(transport);
        self
    }

    /// Takes timestamps from `clock` instead of the system clock.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Register a submission endpoint (replacing one with the same id).
    pub fn register_endpoint(&mut self, endpoint: SubmissionEndpoint) {
        self.endpoints.insert(endpoint.id.clone(), endpoint);
    }

    /// The endpoint with `id`.
    #[must_use]
    pub fn endpoint(&self, id: &str) -> Option<&SubmissionEndpoint> {
        self.endpoints.get(id)
    }

    /// Create a new submission without metadata. XBRL needs the reporting
    /// entity, so an XBRL submission must be created with
    /// [`SubmissionApi::create_submission_with_metadata`].
    ///
    /// # Errors
    ///
    /// As [`SubmissionApi::create_submission_with_metadata`].
    pub fn create_submission(
        &mut self,
        regulation: String,
        records: &[AuditRecord],
        report: &ComplianceReport,
        format: SubmissionFormat,
    ) -> AuditResult<Uuid> {
        self.create_submission_with_metadata(regulation, records, report, format, HashMap::new())
    }

    /// Create a new draft submission with `metadata` (the fields endpoints
    /// require, and for XBRL the reporting entity: see
    /// [`xbrl::XbrlEntity::from_metadata`]).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for metadata keys with the reserved
    /// prefix or an XBRL submission without a valid entity;
    /// serialisation errors of the content.
    pub fn create_submission_with_metadata(
        &mut self,
        regulation: String,
        records: &[AuditRecord],
        report: &ComplianceReport,
        format: SubmissionFormat,
        metadata: HashMap<String, String>,
    ) -> AuditResult<Uuid> {
        if let Some(key) = metadata
            .keys()
            .find(|k| k.starts_with(RESERVED_METADATA_PREFIX))
        {
            return Err(AuditError::InvalidRecord(format!(
                "metadata key {key:?} uses the reserved prefix {RESERVED_METADATA_PREFIX:?}"
            )));
        }
        let submission_id = Uuid::new_v4();
        let content = self.generate_submission_content(format, records, report, &metadata)?;

        let submission = RegulatorySubmission {
            id: submission_id,
            regulation,
            format,
            content,
            status: SubmissionStatus::Draft,
            created_at: self.clock.now(),
            submitted_at: None,
            confirmed_at: None,
            metadata,
        };

        self.submissions.insert(submission_id, submission);
        Ok(submission_id)
    }

    /// Sets a metadata field of a draft submission.
    ///
    /// # Errors
    ///
    /// [`AuditError::RecordNotFound`]; [`AuditError::InvalidRecord`] when
    /// the submission is no longer a draft, the key uses the reserved
    /// prefix, or the key names the reporting entity of an XBRL submission
    /// (fixed in its content).
    pub fn set_metadata(
        &mut self,
        submission_id: Uuid,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> AuditResult<()> {
        let key = key.into();
        let submission = self
            .submissions
            .get_mut(&submission_id)
            .ok_or(AuditError::RecordNotFound(submission_id))?;
        if submission.status != SubmissionStatus::Draft {
            return Err(AuditError::InvalidRecord(format!(
                "submission {submission_id} is no longer a draft"
            )));
        }
        if key.starts_with(RESERVED_METADATA_PREFIX) {
            return Err(AuditError::InvalidRecord(format!(
                "metadata key {key:?} uses the reserved prefix {RESERVED_METADATA_PREFIX:?}"
            )));
        }
        if submission.format == SubmissionFormat::Xbrl && XBRL_ENTITY_KEYS.contains(&key.as_str()) {
            return Err(AuditError::InvalidRecord(format!(
                "the XBRL reporting entity ({key}) is fixed when the submission is created"
            )));
        }
        submission.metadata.insert(key, value.into());
        Ok(())
    }

    fn transport(&self) -> AuditResult<Arc<dyn SubmissionTransport>> {
        self.transport.clone().ok_or_else(|| {
            AuditError::not_configured("submission transport (SubmissionApi::with_transport)")
        })
    }

    /// Submit a draft to the endpoint `endpoint_id` through the configured
    /// transport.
    ///
    /// The returned receipt carries the receipt number the receiving system
    /// issued and the state it reported (`Submitted` while pending,
    /// `Confirmed` when it accepted the submission at once).
    ///
    /// # Errors
    ///
    /// * [`AuditError::InvalidRecord`] for an unknown endpoint, a format the
    ///   endpoint does not accept, a missing required field, or a
    ///   submission that is not a draft;
    /// * [`AuditError::RecordNotFound`] for an unknown submission;
    /// * "not configured" without a transport, endpoint URL or credentials;
    /// * the transport's errors ("outcome unknown" leaves the draft as it
    ///   is, so that it can be sent again with the same idempotency key);
    /// * [`AuditError::ExportError`] when the regulator rejected the
    ///   submission (its state becomes `Rejected`).
    pub fn submit(
        &mut self,
        submission_id: Uuid,
        endpoint_id: &str,
    ) -> AuditResult<SubmissionReceipt> {
        let endpoint = self
            .endpoints
            .get(endpoint_id)
            .ok_or_else(|| {
                AuditError::InvalidRecord(format!("Endpoint not found: {}", endpoint_id))
            })?
            .clone();
        let submission = self
            .submissions
            .get(&submission_id)
            .ok_or(AuditError::RecordNotFound(submission_id))?;
        Self::validate_submission(submission, &endpoint)?;
        if submission.status != SubmissionStatus::Draft {
            return Err(AuditError::InvalidRecord(format!(
                "submission {submission_id} is {:?}, not a draft",
                submission.status
            )));
        }
        let transport = self.transport()?;
        let regulator = transport.submit(&endpoint, submission)?;
        let now = self.clock.now();
        let submission = self
            .submissions
            .get_mut(&submission_id)
            .ok_or(AuditError::RecordNotFound(submission_id))?;
        submission.metadata.insert(
            RECEIPT_NUMBER_KEY.to_string(),
            regulator.receipt_number.clone(),
        );
        submission
            .metadata
            .insert(SUBMITTED_TO_KEY.to_string(), endpoint_id.to_string());
        submission.submitted_at = Some(now);
        Self::apply(submission, &regulator, now)?;

        Ok(SubmissionReceipt {
            submission_id,
            receipt_number: regulator.receipt_number,
            submitted_at: now,
            endpoint: endpoint_id.to_string(),
            status: submission.status,
        })
    }

    /// Records what the regulator reported; a rejection is an error.
    fn apply(
        submission: &mut RegulatorySubmission,
        regulator: &RegulatorReceipt,
        now: DateTime<Utc>,
    ) -> AuditResult<()> {
        if let Some(message) = &regulator.message {
            submission
                .metadata
                .insert(REGULATOR_MESSAGE_KEY.to_string(), message.clone());
        }
        match regulator.status {
            AcknowledgementStatus::Pending => {
                if submission.status == SubmissionStatus::Draft {
                    submission.status = SubmissionStatus::Submitted;
                }
                Ok(())
            }
            AcknowledgementStatus::Accepted => {
                if submission.status != SubmissionStatus::Confirmed {
                    submission.status = SubmissionStatus::Confirmed;
                    submission.confirmed_at = Some(now);
                }
                Ok(())
            }
            AcknowledgementStatus::Rejected => {
                submission.status = SubmissionStatus::Rejected;
                Err(AuditError::ExportError(format!(
                    "the regulator rejected submission {} (receipt {}): {}",
                    submission.id,
                    regulator.receipt_number,
                    regulator.message.as_deref().unwrap_or("no reason given")
                )))
            }
        }
    }

    /// Asks the receiving system for the state of a submitted submission
    /// and records it (`Confirmed` when accepted, `Rejected` when rejected).
    ///
    /// # Errors
    ///
    /// [`AuditError::RecordNotFound`]; [`AuditError::InvalidRecord`] for a
    /// submission that was never submitted; "not configured" without a
    /// transport; the transport's errors; [`AuditError::ExportError`] when
    /// the regulator rejected it.
    pub fn check_status(&mut self, submission_id: Uuid) -> AuditResult<RegulatorReceipt> {
        let submission = self
            .submissions
            .get(&submission_id)
            .ok_or(AuditError::RecordNotFound(submission_id))?;
        let (Some(receipt), Some(endpoint_id)) = (
            submission.metadata.get(RECEIPT_NUMBER_KEY),
            submission.metadata.get(SUBMITTED_TO_KEY),
        ) else {
            return Err(AuditError::InvalidRecord(format!(
                "submission {submission_id} has not been submitted"
            )));
        };
        let endpoint = self
            .endpoints
            .get(endpoint_id)
            .ok_or_else(|| AuditError::InvalidRecord(format!("Endpoint not found: {endpoint_id}")))?
            .clone();
        let receipt = receipt.clone();
        let transport = self.transport()?;
        let regulator = transport.status(&endpoint, &receipt)?;
        let now = self.clock.now();
        let submission = self
            .submissions
            .get_mut(&submission_id)
            .ok_or(AuditError::RecordNotFound(submission_id))?;
        Self::apply(submission, &regulator, now)?;
        Ok(regulator)
    }

    /// Confirms a submission once the regulator has accepted it: asks the
    /// receiving system ([`SubmissionApi::check_status`]) and succeeds only
    /// for an accepted submission (at once for one already confirmed).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a draft, a rejected submission or
    /// one the regulator has not decided on yet (it stays `Submitted`); the
    /// errors of [`SubmissionApi::check_status`].
    pub fn confirm_submission(&mut self, submission_id: Uuid) -> AuditResult<()> {
        let status = self
            .submissions
            .get(&submission_id)
            .ok_or(AuditError::RecordNotFound(submission_id))?
            .status;
        match status {
            SubmissionStatus::Confirmed => return Ok(()),
            SubmissionStatus::Draft => {
                return Err(AuditError::InvalidRecord(format!(
                    "submission {submission_id} has not been submitted"
                )));
            }
            SubmissionStatus::Rejected => {
                return Err(AuditError::InvalidRecord(format!(
                    "submission {submission_id} was rejected"
                )));
            }
            SubmissionStatus::Submitted => {}
        }
        let regulator = self.check_status(submission_id)?;
        match regulator.status {
            AcknowledgementStatus::Accepted => Ok(()),
            _ => Err(AuditError::InvalidRecord(format!(
                "submission {submission_id} is not acknowledged yet (receipt {} pending)",
                regulator.receipt_number
            ))),
        }
    }

    /// Get a submission by ID
    pub fn get_submission(&self, id: Uuid) -> Option<&RegulatorySubmission> {
        self.submissions.get(&id)
    }

    /// Get all submissions for a regulation
    pub fn get_submissions_by_regulation(&self, regulation: &str) -> Vec<&RegulatorySubmission> {
        self.submissions
            .values()
            .filter(|s| s.regulation == regulation)
            .collect()
    }

    /// Checks a submission against an endpoint profile.
    fn validate_submission(
        submission: &RegulatorySubmission,
        endpoint: &SubmissionEndpoint,
    ) -> AuditResult<()> {
        if !endpoint.supported_formats.contains(&submission.format) {
            return Err(AuditError::InvalidRecord(format!(
                "Format {:?} not supported by endpoint",
                submission.format
            )));
        }
        for field in &endpoint.required_fields {
            if !submission.metadata.contains_key(field) {
                return Err(AuditError::InvalidRecord(format!(
                    "Required field missing: {}",
                    field
                )));
            }
        }
        Ok(())
    }

    /// Generate submission content
    fn generate_submission_content(
        &self,
        format: SubmissionFormat,
        records: &[AuditRecord],
        report: &ComplianceReport,
        metadata: &HashMap<String, String>,
    ) -> AuditResult<String> {
        match format {
            SubmissionFormat::Xbrl => self.generate_xbrl(records, report, metadata),
            SubmissionFormat::Xml => self.generate_xml(records, report),
            SubmissionFormat::Json => self.generate_json(records, report),
            SubmissionFormat::Csv => self.generate_csv(records, report),
        }
    }

    fn generate_xbrl(
        &self,
        _records: &[AuditRecord],
        report: &ComplianceReport,
        metadata: &HashMap<String, String>,
    ) -> AuditResult<String> {
        let entity = xbrl::XbrlEntity::from_metadata(metadata)?;
        xbrl::write_instance(report, &entity)
    }

    fn generate_xml(
        &self,
        _records: &[AuditRecord],
        report: &ComplianceReport,
    ) -> AuditResult<String> {
        Ok(format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<ComplianceSubmission>
  <TotalDecisions>{}</TotalDecisions>
  <AutomaticDecisions>{}</AutomaticDecisions>
  <DiscretionaryDecisions>{}</DiscretionaryDecisions>
  <HumanOverrides>{}</HumanOverrides>
  <IntegrityVerified>{}</IntegrityVerified>
  <GeneratedAt>{}</GeneratedAt>
</ComplianceSubmission>"#,
            report.total_decisions,
            report.automatic_decisions,
            report.discretionary_decisions,
            report.human_overrides,
            report.integrity_verified,
            report.generated_at.to_rfc3339()
        ))
    }

    fn generate_json(
        &self,
        _records: &[AuditRecord],
        report: &ComplianceReport,
    ) -> AuditResult<String> {
        serde_json::to_string_pretty(report).map_err(crate::AuditError::SerializationError)
    }

    fn generate_csv(
        &self,
        _records: &[AuditRecord],
        report: &ComplianceReport,
    ) -> AuditResult<String> {
        Ok(format!(
            "TotalDecisions,AutomaticDecisions,DiscretionaryDecisions,HumanOverrides,IntegrityVerified,GeneratedAt\n{},{},{},{},{},{}",
            report.total_decisions,
            report.automatic_decisions,
            report.discretionary_decisions,
            report.human_overrides,
            report.integrity_verified,
            report.generated_at.to_rfc3339()
        ))
    }

    /// The built-in profiles: formats and required fields, no URL.
    fn default_endpoints() -> HashMap<String, SubmissionEndpoint> {
        let mut endpoints = HashMap::new();

        endpoints.insert(
            "sec-edgar".to_string(),
            SubmissionEndpoint {
                id: "sec-edgar".to_string(),
                name: "SEC EDGAR".to_string(),
                url: String::new(),
                supported_formats: vec![SubmissionFormat::Xbrl, SubmissionFormat::Xml],
                required_fields: vec!["cik".to_string(), "form_type".to_string()],
                authentication_required: true,
            },
        );

        endpoints.insert(
            "gdpr-dpa".to_string(),
            SubmissionEndpoint {
                id: "gdpr-dpa".to_string(),
                name: "GDPR Data Protection Authority".to_string(),
                url: String::new(),
                supported_formats: vec![
                    SubmissionFormat::Xml,
                    SubmissionFormat::Json,
                    SubmissionFormat::Csv,
                ],
                required_fields: vec!["organization_id".to_string(), "dpo_contact".to_string()],
                authentication_required: true,
            },
        );

        endpoints.insert(
            "hhs-ocr".to_string(),
            SubmissionEndpoint {
                id: "hhs-ocr".to_string(),
                name: "HHS Office for Civil Rights (HIPAA)".to_string(),
                url: String::new(),
                supported_formats: vec![SubmissionFormat::Xml, SubmissionFormat::Csv],
                required_fields: vec!["entity_id".to_string(), "privacy_officer".to_string()],
                authentication_required: true,
            },
        );

        endpoints
    }
}

impl Default for SubmissionApi {
    fn default() -> Self {
        Self::new()
    }
}

/// Regulatory submission
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegulatorySubmission {
    pub id: Uuid,
    pub regulation: String,
    pub format: SubmissionFormat,
    pub content: String,
    pub status: SubmissionStatus,
    pub created_at: DateTime<Utc>,
    pub submitted_at: Option<DateTime<Utc>>,
    pub confirmed_at: Option<DateTime<Utc>>,
    pub metadata: HashMap<String, String>,
}

/// Submission format
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum SubmissionFormat {
    Xbrl,
    Xml,
    Json,
    Csv,
}

/// Submission status
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum SubmissionStatus {
    Draft,
    Submitted,
    Confirmed,
    Rejected,
}

/// Submission endpoint
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmissionEndpoint {
    pub id: String,
    pub name: String,
    pub url: String,
    pub supported_formats: Vec<SubmissionFormat>,
    pub required_fields: Vec<String>,
    pub authentication_required: bool,
}

/// Submission receipt
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmissionReceipt {
    pub submission_id: Uuid,
    pub receipt_number: String,
    pub submitted_at: DateTime<Utc>,
    pub endpoint: String,
    pub status: SubmissionStatus,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};

    fn create_test_records(count: usize) -> Vec<AuditRecord> {
        (0..count)
            .map(|_| {
                AuditRecord::new(
                    EventType::AutomaticDecision,
                    Actor::System {
                        component: "test".to_string(),
                    },
                    "statute-123".to_string(),
                    Uuid::new_v4(),
                    DecisionContext::default(),
                    DecisionResult::Deterministic {
                        effect_applied: "approved".to_string(),
                        parameters: HashMap::new(),
                    },
                    None,
                )
            })
            .collect()
    }

    fn create_test_compliance_report() -> ComplianceReport {
        ComplianceReport {
            total_decisions: 100,
            automatic_decisions: 80,
            discretionary_decisions: 15,
            human_overrides: 5,
            integrity_verified: true,
            generated_at: chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, 24, 9, 0, 0)
                .single()
                .unwrap_or_default(),
        }
    }

    fn cik() -> HashMap<String, String> {
        HashMap::from([("cik".to_string(), "320193".to_string())])
    }

    #[test]
    fn test_submission_api_creation() {
        let api = SubmissionApi::new();
        assert!(api.submissions.is_empty());
        assert!(!api.endpoints.is_empty());
    }

    #[test]
    fn test_create_submission() {
        let mut api = SubmissionApi::new();
        let records = create_test_records(10);
        let report = create_test_compliance_report();

        let id = api
            .create_submission(
                "GDPR".to_string(),
                &records,
                &report,
                SubmissionFormat::Json,
            )
            .unwrap();

        let submission = api.get_submission(id).unwrap();
        assert_eq!(submission.regulation, "GDPR");
        assert_eq!(submission.status, SubmissionStatus::Draft);
    }

    #[test]
    fn test_submit_submission() {
        let transport = Arc::new(tests_net::ScriptedTransport::new(vec![Ok(
            RegulatorReceipt::new("GW-0001", AcknowledgementStatus::Pending, None).unwrap(),
        )]));
        let mut api = SubmissionApi::new().with_transport(transport.clone());
        let records = create_test_records(10);
        let report = create_test_compliance_report();

        let id = api
            .create_submission(
                "GDPR".to_string(),
                &records,
                &report,
                SubmissionFormat::Json,
            )
            .unwrap();
        api.set_metadata(id, "organization_id", "ORG123").unwrap();
        api.set_metadata(id, "dpo_contact", "dpo@example.com")
            .unwrap();

        let receipt = api.submit(id, "gdpr-dpa").unwrap();
        assert_eq!(receipt.status, SubmissionStatus::Submitted);
        assert_eq!(receipt.receipt_number, "GW-0001");
        assert_eq!(transport.submitted(), vec![id]);
        // A submitted submission is no longer a draft.
        assert!(api.set_metadata(id, "x", "y").is_err());
        assert!(api.submit(id, "gdpr-dpa").is_err());
    }

    #[test]
    fn test_confirm_submission() {
        let transport = Arc::new(tests_net::ScriptedTransport::new(vec![
            Ok(RegulatorReceipt::new("GW-7", AcknowledgementStatus::Pending, None).unwrap()),
            Ok(RegulatorReceipt::new("GW-7", AcknowledgementStatus::Pending, None).unwrap()),
            Ok(RegulatorReceipt::new("GW-7", AcknowledgementStatus::Accepted, None).unwrap()),
        ]));
        let mut api = SubmissionApi::new().with_transport(transport);
        let records = create_test_records(10);
        let report = create_test_compliance_report();
        let id = api
            .create_submission_with_metadata(
                "SOX".to_string(),
                &records,
                &report,
                SubmissionFormat::Xml,
                HashMap::from([
                    ("cik".to_string(), "320193".to_string()),
                    ("form_type".to_string(), "10-K".to_string()),
                ]),
            )
            .unwrap();
        // A draft cannot be confirmed.
        assert!(api.confirm_submission(id).is_err());
        api.submit(id, "sec-edgar").unwrap();
        // Pending: not confirmed, still submitted.
        assert!(api.confirm_submission(id).is_err());
        assert_eq!(
            api.get_submission(id).unwrap().status,
            SubmissionStatus::Submitted
        );
        api.confirm_submission(id).unwrap();
        let submission = api.get_submission(id).unwrap();
        assert_eq!(submission.status, SubmissionStatus::Confirmed);
        assert!(submission.confirmed_at.is_some());
    }

    #[test]
    fn test_get_submissions_by_regulation() {
        let mut api = SubmissionApi::new();
        let records = create_test_records(10);
        let report = create_test_compliance_report();

        api.create_submission(
            "GDPR".to_string(),
            &records,
            &report,
            SubmissionFormat::Json,
        )
        .unwrap();
        api.create_submission("GDPR".to_string(), &records, &report, SubmissionFormat::Xml)
            .unwrap();
        api.create_submission_with_metadata(
            "SOX".to_string(),
            &records,
            &report,
            SubmissionFormat::Xbrl,
            cik(),
        )
        .unwrap();

        let gdpr_submissions = api.get_submissions_by_regulation("GDPR");
        assert_eq!(gdpr_submissions.len(), 2);
    }

    #[test]
    fn test_format_generation() {
        let api = SubmissionApi::new();
        let records = create_test_records(5);
        let report = create_test_compliance_report();

        // Test JSON
        let json_content = api
            .generate_submission_content(SubmissionFormat::Json, &records, &report, &HashMap::new())
            .unwrap();
        assert!(json_content.contains("total_decisions"));

        // Test XML
        let xml_content = api
            .generate_submission_content(SubmissionFormat::Xml, &records, &report, &HashMap::new())
            .unwrap();
        assert!(xml_content.contains("<ComplianceSubmission>"));

        // Test CSV
        let csv_content = api
            .generate_submission_content(SubmissionFormat::Csv, &records, &report, &HashMap::new())
            .unwrap();
        assert!(csv_content.contains("TotalDecisions"));

        // Test XBRL
        let xbrl_content = api
            .generate_submission_content(SubmissionFormat::Xbrl, &records, &report, &cik())
            .unwrap();
        assert!(xbrl_content.contains("<xbrl"));
    }

    #[test]
    fn test_default_endpoints() {
        let api = SubmissionApi::new();
        assert!(api.endpoints.contains_key("sec-edgar"));
        assert!(api.endpoints.contains_key("gdpr-dpa"));
        assert!(api.endpoints.contains_key("hhs-ocr"));
    }

    #[test]
    fn pretence_submit_without_transport_is_not_configured() {
        let mut api = SubmissionApi::new();
        let id = api
            .create_submission(
                "GDPR".to_string(),
                &create_test_records(1),
                &create_test_compliance_report(),
                SubmissionFormat::Json,
            )
            .unwrap();
        let s = api.submissions.get_mut(&id).unwrap();
        s.metadata.insert("organization_id".into(), "ORG".into());
        s.metadata
            .insert("dpo_contact".into(), "dpo@example.org".into());
        let err = api.submit(id, "gdpr-dpa").unwrap_err();
        assert!(err.is_not_configured(), "{err}");
    }

    #[test]
    fn pretence_confirm_draft_is_refused() {
        let mut api = SubmissionApi::new();
        let id = api
            .create_submission(
                "SOX".to_string(),
                &create_test_records(1),
                &create_test_compliance_report(),
                SubmissionFormat::Xml,
            )
            .unwrap();
        assert!(api.confirm_submission(id).is_err());
    }

    #[test]
    fn pretence_xbrl_without_cik_is_refused() {
        let mut api = SubmissionApi::new();
        assert!(
            api.create_submission(
                "SOX".to_string(),
                &create_test_records(1),
                &create_test_compliance_report(),
                SubmissionFormat::Xbrl,
            )
            .is_err()
        );
    }

    #[test]
    fn test_validation_missing_required_fields() {
        let mut api = SubmissionApi::new();
        let records = create_test_records(10);
        let report = create_test_compliance_report();

        let id = api
            .create_submission(
                "GDPR".to_string(),
                &records,
                &report,
                SubmissionFormat::Json,
            )
            .unwrap();

        // Try to submit without required metadata
        let result = api.submit(id, "gdpr-dpa");
        assert!(result.is_err());
    }
}

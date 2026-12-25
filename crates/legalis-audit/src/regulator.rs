//! Regulatory audit log export functionality.
//!
//! This module provides standardized export formats for regulatory compliance,
//! including formats specific to various regulatory bodies (GDPR, CCPA, SOX, etc.).

use crate::compliance::{
    CONTROL_IMPLEMENTED, CONTROL_NOT_ASSESSED, CONTROL_NOT_IMPLEMENTED,
    DISCLOSURE_PURPOSE_METADATA_KEY, PHI_METADATA_KEY, UNKNOWN_PURPOSE,
};
use crate::text::{csv_text, xml_escape};
use crate::{
    Actor, AuditError, AuditRecord, AuditResult, ComplianceReport, DecisionContext, EventType,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Regulatory export format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegulatoryFormat {
    /// Generic CSV format suitable for most regulators
    StandardCsv,
    /// Detailed JSON format with full context
    DetailedJson,
    /// XML format (common for government agencies)
    Xml,
    /// GDPR-compliant export (Article 15)
    GdprCompliant,
    /// SOX-compliant audit trail export
    SoxCompliant,
    /// HIPAA-compliant audit log
    HipaaCompliant,
}

/// Regulatory export configuration.
#[derive(Debug, Clone)]
pub struct ExportConfig {
    /// Export format
    pub format: RegulatoryFormat,
    /// Include full decision context (CSV, JSON and XML formats)
    pub include_context: bool,
    /// Include actor details: the identity and role behind the actor type,
    /// and the person a discretionary decision is assigned to (CSV, JSON and
    /// XML formats). The decision context may name people too.
    pub include_actor_details: bool,
    /// Include integrity verification data (CSV, JSON and XML formats)
    pub include_integrity_data: bool,
    /// Time range filter
    pub time_range: Option<(DateTime<Utc>, DateTime<Utc>)>,
    /// Statute ID filter
    pub statute_filter: Option<Vec<String>>,
}

impl ExportConfig {
    /// Creates a new export configuration.
    pub fn new(format: RegulatoryFormat) -> Self {
        Self {
            format,
            include_context: true,
            include_actor_details: true,
            include_integrity_data: true,
            time_range: None,
            statute_filter: None,
        }
    }

    /// Sets whether to include decision context.
    pub fn with_context(mut self, include: bool) -> Self {
        self.include_context = include;
        self
    }

    /// Sets whether to include actor details.
    pub fn with_actor_details(mut self, include: bool) -> Self {
        self.include_actor_details = include;
        self
    }

    /// Sets whether to include integrity verification data.
    pub fn with_integrity_data(mut self, include: bool) -> Self {
        self.include_integrity_data = include;
        self
    }

    /// Sets a time range filter.
    pub fn with_time_range(mut self, start: DateTime<Utc>, end: DateTime<Utc>) -> Self {
        self.time_range = Some((start, end));
        self
    }

    /// Sets a statute ID filter.
    pub fn with_statute_filter(mut self, statutes: Vec<String>) -> Self {
        self.statute_filter = Some(statutes);
        self
    }

    /// Filters records based on configuration.
    pub fn filter_records<'a>(&self, records: &'a [AuditRecord]) -> Vec<&'a AuditRecord> {
        records
            .iter()
            .filter(|r| {
                // Time range filter
                if let Some((start, end)) = self.time_range
                    && (r.timestamp < start || r.timestamp > end)
                {
                    return false;
                }

                // Statute filter
                if let Some(ref statutes) = self.statute_filter
                    && !statutes.contains(&r.statute_id)
                {
                    return false;
                }

                true
            })
            .collect()
    }
}

/// What only the organisation can say about itself. A GDPR or SOX export
/// needs it; nothing here is guessed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OrganisationProfile {
    controller_name: String,
    controller_contact: String,
    purpose: Option<String>,
    legal_basis: Option<String>,
    retention_period: Option<String>,
    supervisory_authority: Option<String>,
    sox_control: Option<SoxControl>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SoxControl {
    id: String,
    description: String,
    owner: String,
}

impl OrganisationProfile {
    /// A profile of the controller.
    pub fn new(controller_name: impl Into<String>, controller_contact: impl Into<String>) -> Self {
        Self {
            controller_name: controller_name.into(),
            controller_contact: controller_contact.into(),
            purpose: None,
            legal_basis: None,
            retention_period: None,
            supervisory_authority: None,
            sox_control: None,
        }
    }

    /// Purpose of the processing, its legal basis and how long the records are
    /// kept (GDPR Article 15(1)).
    #[must_use]
    pub fn with_processing(
        mut self,
        purpose: impl Into<String>,
        legal_basis: impl Into<String>,
        retention_period: impl Into<String>,
    ) -> Self {
        self.purpose = Some(purpose.into());
        self.legal_basis = Some(legal_basis.into());
        self.retention_period = Some(retention_period.into());
        self
    }

    /// The authority with which a data subject can lodge a complaint.
    #[must_use]
    pub fn with_supervisory_authority(mut self, authority: impl Into<String>) -> Self {
        self.supervisory_authority = Some(authority.into());
        self
    }

    /// The internal control that the audit trail belongs to (SOX).
    #[must_use]
    pub fn with_sox_control(
        mut self,
        id: impl Into<String>,
        description: impl Into<String>,
        owner: impl Into<String>,
    ) -> Self {
        self.sox_control = Some(SoxControl {
            id: id.into(),
            description: description.into(),
            owner: owner.into(),
        });
        self
    }
}

/// What the hash chain of the records shows.
struct ChainEvidence {
    status: &'static str,
    detail: String,
}

impl ChainEvidence {
    fn of(records: &[AuditRecord]) -> Self {
        if records.is_empty() {
            return Self {
                status: CONTROL_NOT_ASSESSED,
                detail: "no records".to_string(),
            };
        }
        match crate::chain::verify_chain(records) {
            Ok(report) => Self {
                status: CONTROL_IMPLEMENTED,
                detail: format!(
                    "hash chain of {} records verified from its first record",
                    report.records
                ),
            },
            Err(e) => Self {
                status: CONTROL_NOT_IMPLEMENTED,
                detail: format!("hash chain does not verify: {e}"),
            },
        }
    }
}

/// Regulatory audit log exporter.
pub struct RegulatoryExporter;

impl RegulatoryExporter {
    /// Exports audit records in the specified regulatory format.
    ///
    /// The GDPR, SOX and HIPAA formats list every selected record in full:
    /// the `include_*` switches of [`ExportConfig`] apply to the CSV, JSON and
    /// XML formats only.
    ///
    /// The integrity statements of the HIPAA and SOX formats come from
    /// verifying the hash chain of all of `records` (the filters of `config`
    /// select what is listed, not what is verified).
    ///
    /// # Errors
    ///
    /// A not-configured error for the GDPR and SOX formats, which state facts
    /// about the organisation: use [`RegulatoryExporter::export_with_profile`].
    pub fn export(
        records: &[AuditRecord],
        config: &ExportConfig,
        report: &ComplianceReport,
    ) -> AuditResult<String> {
        Self::export_inner(records, config, report, None)
    }

    /// [`RegulatoryExporter::export`] with the organisation's own statements.
    ///
    /// # Errors
    ///
    /// A not-configured error when the profile lacks what the format states:
    /// processing details for GDPR, the control for SOX.
    pub fn export_with_profile(
        records: &[AuditRecord],
        config: &ExportConfig,
        report: &ComplianceReport,
        profile: &OrganisationProfile,
    ) -> AuditResult<String> {
        Self::export_inner(records, config, report, Some(profile))
    }

    fn export_inner(
        records: &[AuditRecord],
        config: &ExportConfig,
        report: &ComplianceReport,
        profile: Option<&OrganisationProfile>,
    ) -> AuditResult<String> {
        let filtered_records = config.filter_records(records);

        match config.format {
            RegulatoryFormat::StandardCsv => Self::export_standard_csv(&filtered_records, config),
            RegulatoryFormat::DetailedJson => {
                Self::export_detailed_json(&filtered_records, config, report)
            }
            RegulatoryFormat::Xml => Self::export_xml(&filtered_records, config, report),
            RegulatoryFormat::GdprCompliant => Self::export_gdpr(&filtered_records, profile),
            RegulatoryFormat::SoxCompliant => {
                Self::export_sox(&filtered_records, profile, &ChainEvidence::of(records))
            }
            RegulatoryFormat::HipaaCompliant => {
                Self::export_hipaa(&filtered_records, &ChainEvidence::of(records))
            }
        }
    }

    /// Exports in standard CSV format (RFC 4180; see
    /// [`crate::export::to_csv`] for spreadsheet formulas).
    fn export_standard_csv(records: &[&AuditRecord], config: &ExportConfig) -> AuditResult<String> {
        let mut header = vec!["record_id", "timestamp", "event_type", "actor_type"];
        if config.include_actor_details {
            header.push("actor_id");
        }
        header.extend(["statute_id", "subject_id", "decision_outcome"]);
        if config.include_context {
            header.push("context");
        }
        if config.include_integrity_data {
            header.extend(["record_hash", "previous_hash"]);
        }
        let mut output = header.join(",");
        output.push('\n');

        for record in records {
            let (actor_type, actor_id) = Self::format_actor(&record.actor);
            let mut row = vec![
                record.id.to_string(),
                record.timestamp.to_rfc3339(),
                Self::format_event_type(&record.event_type),
                actor_type,
            ];
            if config.include_actor_details {
                row.push(csv_text(&actor_id));
            }
            row.push(csv_text(&record.statute_id));
            row.push(record.subject_id.to_string());
            row.push(csv_text(&Self::format_outcome(record)));
            if config.include_context {
                row.push(csv_text(&serde_json::to_string(&record.context)?));
            }
            if config.include_integrity_data {
                row.push(csv_text(&record.record_hash));
                row.push(csv_text(record.previous_hash.as_deref().unwrap_or("")));
            }
            output.push_str(&row.join(","));
            output.push('\n');
        }
        Ok(output)
    }

    /// The JSON form of `record` with only what `config` includes. With
    /// every option on it is the record itself.
    fn record_view(record: &AuditRecord, config: &ExportConfig) -> AuditResult<Value> {
        let mut view = serde_json::to_value(record)?;
        if let Some(fields) = view.as_object_mut() {
            if !config.include_context {
                fields.remove("context");
            }
            if !config.include_integrity_data {
                fields.remove("record_hash");
                fields.remove("previous_hash");
            }
            if !config.include_actor_details {
                fields.insert(
                    "actor".to_string(),
                    json!({ "type": Self::format_actor(&record.actor).0 }),
                );
                if let Some(result) = fields.get_mut("result") {
                    remove_assignee(result);
                }
            }
        }
        Ok(view)
    }

    /// Exports in detailed JSON format.
    fn export_detailed_json(
        records: &[&AuditRecord],
        config: &ExportConfig,
        report: &ComplianceReport,
    ) -> AuditResult<String> {
        #[derive(Serialize)]
        struct Export<'a> {
            export_metadata: ExportMetadata,
            compliance_summary: &'a ComplianceReport,
            audit_records: Vec<Value>,
        }

        let audit_records = records
            .iter()
            .map(|r| Self::record_view(r, config))
            .collect::<AuditResult<Vec<_>>>()?;
        let export = Export {
            export_metadata: ExportMetadata {
                export_timestamp: Utc::now(),
                record_count: audit_records.len(),
                format: "detailed_json".to_string(),
                includes_context: config.include_context,
                includes_actor_details: config.include_actor_details,
                includes_integrity_data: config.include_integrity_data,
            },
            compliance_summary: report,
            audit_records,
        };

        Ok(serde_json::to_string_pretty(&export)?)
    }

    /// Exports in XML format.
    fn export_xml(
        records: &[&AuditRecord],
        config: &ExportConfig,
        report: &ComplianceReport,
    ) -> AuditResult<String> {
        let mut out = String::new();
        out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        out.push_str("<audit_log_export>\n");

        out.push_str("  <export_metadata>\n");
        element(&mut out, 4, "timestamp", &Utc::now().to_rfc3339());
        element(&mut out, 4, "record_count", &records.len().to_string());
        for (name, included) in [
            ("includes_context", config.include_context),
            ("includes_actor_details", config.include_actor_details),
            ("includes_integrity_data", config.include_integrity_data),
        ] {
            element(&mut out, 4, name, &included.to_string());
        }
        out.push_str("  </export_metadata>\n");

        out.push_str("  <compliance_summary>\n");
        for (name, value) in [
            ("total_decisions", report.total_decisions.to_string()),
            (
                "automatic_decisions",
                report.automatic_decisions.to_string(),
            ),
            (
                "discretionary_decisions",
                report.discretionary_decisions.to_string(),
            ),
            ("human_overrides", report.human_overrides.to_string()),
            ("integrity_verified", report.integrity_verified.to_string()),
        ] {
            element(&mut out, 4, name, &value);
        }
        out.push_str("  </compliance_summary>\n");

        out.push_str("  <audit_records>\n");
        for record in records {
            out.push_str("    <record>\n");
            element(&mut out, 6, "id", &record.id.to_string());
            element(&mut out, 6, "timestamp", &record.timestamp.to_rfc3339());
            element(
                &mut out,
                6,
                "event_type",
                &Self::format_event_type(&record.event_type),
            );
            element(&mut out, 6, "statute_id", &record.statute_id);
            element(&mut out, 6, "subject_id", &record.subject_id.to_string());
            element(
                &mut out,
                6,
                "decision_outcome",
                &Self::format_outcome(record),
            );

            let (actor_type, actor_id) = Self::format_actor(&record.actor);
            out.push_str("      <actor>\n");
            element(&mut out, 8, "type", &actor_type);
            if config.include_actor_details {
                element(&mut out, 8, "id", &actor_id);
                if let Actor::User { role, .. } = &record.actor {
                    element(&mut out, 8, "role", role);
                }
            }
            out.push_str("      </actor>\n");

            if config.include_context {
                Self::write_context_xml(&mut out, &record.context);
            }

            if config.include_integrity_data {
                out.push_str("      <integrity>\n");
                element(&mut out, 8, "record_hash", &record.record_hash);
                if let Some(prev) = &record.previous_hash {
                    element(&mut out, 8, "previous_hash", prev);
                }
                out.push_str("      </integrity>\n");
            }

            out.push_str("    </record>\n");
        }
        out.push_str("  </audit_records>\n");
        out.push_str("</audit_log_export>\n");

        Ok(out)
    }

    /// The decision context: attributes and metadata by name, conditions in
    /// evaluation order.
    fn write_context_xml(out: &mut String, context: &DecisionContext) {
        out.push_str("      <context>\n");
        for (tag, entries) in [
            ("attribute", &context.attributes),
            ("metadata", &context.metadata),
        ] {
            let sorted: std::collections::BTreeMap<_, _> = entries.iter().collect();
            for (name, value) in sorted {
                out.push_str(&format!(
                    "        <{tag} name=\"{}\">{}</{tag}>\n",
                    xml_escape(name),
                    xml_escape(value)
                ));
            }
        }
        for condition in &context.evaluated_conditions {
            out.push_str("        <evaluated_condition>\n");
            element(out, 10, "description", &condition.description);
            element(out, 10, "result", &condition.result.to_string());
            if let Some(value) = &condition.input_value {
                element(out, 10, "input_value", value);
            }
            if let Some(value) = &condition.threshold {
                element(out, 10, "threshold", value);
            }
            out.push_str("        </evaluated_condition>\n");
        }
        out.push_str("      </context>\n");
    }

    /// A GDPR Article 15 access report with the organisation's statements.
    fn export_gdpr(
        records: &[&AuditRecord],
        profile: Option<&OrganisationProfile>,
    ) -> AuditResult<String> {
        #[derive(Serialize)]
        struct GdprExport<'a> {
            controller_information: ControllerInfo<'a>,
            data_subject_rights: Vec<&'static str>,
            processing_activities: Vec<ProcessingActivity<'a>>,
            legal_basis: &'a str,
        }

        #[derive(Serialize)]
        struct ControllerInfo<'a> {
            name: &'a str,
            contact: &'a str,
            supervisory_authority: Option<&'a str>,
            export_date: DateTime<Utc>,
            data_retention_period: &'a str,
        }

        #[derive(Serialize)]
        struct ProcessingActivity<'a> {
            record: &'a AuditRecord,
            purpose: &'a str,
            legal_basis: &'a str,
        }

        let Some(profile) = profile else {
            return Err(AuditError::not_configured(
                "organisation profile for a GDPR export",
            ));
        };
        let (Some(purpose), Some(legal_basis), Some(retention)) = (
            profile.purpose.as_deref(),
            profile.legal_basis.as_deref(),
            profile.retention_period.as_deref(),
        ) else {
            return Err(AuditError::not_configured(
                "purpose, legal basis and retention period of the processing",
            ));
        };

        let export = GdprExport {
            controller_information: ControllerInfo {
                name: &profile.controller_name,
                contact: &profile.controller_contact,
                supervisory_authority: profile.supervisory_authority.as_deref(),
                export_date: Utc::now(),
                data_retention_period: retention,
            },
            // What the Regulation grants the data subject.
            data_subject_rights: vec![
                "Article 15: access",
                "Article 16: rectification",
                "Article 17: erasure, subject to Article 17(3)",
                "Article 18: restriction of processing",
                "Article 21: objection, where it applies",
                "Article 22: safeguards for automated decisions",
                "Article 77: complaint to a supervisory authority",
            ],
            processing_activities: records
                .iter()
                .map(|&record| ProcessingActivity {
                    record,
                    purpose,
                    legal_basis,
                })
                .collect(),
            legal_basis,
        };

        Ok(serde_json::to_string_pretty(&export)?)
    }

    /// Exports in SOX-compliant format.
    fn export_sox(
        records: &[&AuditRecord],
        profile: Option<&OrganisationProfile>,
        evidence: &ChainEvidence,
    ) -> AuditResult<String> {
        #[derive(Serialize)]
        struct SoxExport<'a> {
            control_information: SoxControlInfo,
            audit_trail: Vec<SoxAuditEntry<'a>>,
            control_effectiveness: ControlEffectiveness,
        }

        #[derive(Serialize)]
        struct SoxControlInfo {
            control_id: String,
            control_description: String,
            control_owner: String,
            review_date: DateTime<Utc>,
        }

        #[derive(Serialize)]
        struct SoxAuditEntry<'a> {
            transaction_id: String,
            timestamp: DateTime<Utc>,
            user: String,
            action: String,
            business_process: String,
            record: &'a AuditRecord,
        }

        #[derive(Serialize)]
        struct ControlEffectiveness {
            integrity_detail: String,
            total_transactions: usize,
            automated_controls: usize,
            manual_reviews: usize,
            exceptions: usize,
            integrity_verified: bool,
        }

        let Some(control) = profile.and_then(|p| p.sox_control.as_ref()) else {
            return Err(AuditError::not_configured(
                "the internal control for a SOX export (OrganisationProfile::with_sox_control)",
            ));
        };
        let count = |wanted: EventType| {
            records
                .iter()
                .filter(|r| {
                    std::mem::discriminant(&r.event_type) == std::mem::discriminant(&wanted)
                })
                .count()
        };

        let audit_trail: Vec<_> = records
            .iter()
            .map(|r| {
                let user = match &r.actor {
                    Actor::User { user_id, .. } => user_id.clone(),
                    Actor::System { component } => format!("SYSTEM:{}", component),
                    Actor::External { system_id } => format!("EXTERNAL:{}", system_id),
                };

                SoxAuditEntry {
                    transaction_id: r.id.to_string(),
                    timestamp: r.timestamp,
                    user,
                    action: Self::format_event_type(&r.event_type),
                    business_process: format!("Legal Decision: {}", r.statute_id),
                    record: r,
                }
            })
            .collect();

        let export = SoxExport {
            control_information: SoxControlInfo {
                control_id: control.id.clone(),
                control_description: control.description.clone(),
                control_owner: control.owner.clone(),
                review_date: Utc::now(),
            },
            audit_trail,
            control_effectiveness: ControlEffectiveness {
                integrity_detail: evidence.detail.clone(),
                total_transactions: records.len(),
                automated_controls: count(EventType::AutomaticDecision),
                manual_reviews: count(EventType::DiscretionaryReview),
                exceptions: count(EventType::HumanOverride),
                integrity_verified: evidence.status == CONTROL_IMPLEMENTED,
            },
        };

        Ok(serde_json::to_string_pretty(&export)?)
    }

    /// Exports in HIPAA-compliant format.
    fn export_hipaa(records: &[&AuditRecord], evidence: &ChainEvidence) -> AuditResult<String> {
        #[derive(Serialize)]
        struct HipaaExport<'a> {
            security_rule_compliance: SecurityRuleInfo,
            access_log: Vec<HipaaAccessEntry<'a>>,
        }

        #[derive(Serialize)]
        struct SecurityRuleInfo {
            audit_controls: String,
            integrity_controls: String,
            transmission_security: String,
        }

        #[derive(Serialize)]
        struct HipaaAccessEntry<'a> {
            date_time: DateTime<Utc>,
            user_id: String,
            access_type: String,
            phi_accessed: String,
            purpose: String,
            record: &'a AuditRecord,
        }

        let access_log: Vec<_> = records
            .iter()
            .map(|r| {
                let user_id = match &r.actor {
                    Actor::User { user_id, .. } => user_id.clone(),
                    Actor::System { component } => format!("SYSTEM:{}", component),
                    Actor::External { system_id } => format!("EXTERNAL:{}", system_id),
                };

                HipaaAccessEntry {
                    date_time: r.timestamp,
                    user_id,
                    access_type: Self::format_event_type(&r.event_type),
                    phi_accessed: match r
                        .context
                        .metadata
                        .get(PHI_METADATA_KEY)
                        .map(|v| v.trim().to_ascii_lowercase())
                        .as_deref()
                    {
                        Some("true") => format!("Subject: {}", r.subject_id),
                        Some("false") => "No protected health information".to_string(),
                        _ => format!("Unclassified, subject: {}", r.subject_id),
                    },
                    purpose: r
                        .context
                        .metadata
                        .get(DISCLOSURE_PURPOSE_METADATA_KEY)
                        .map_or(UNKNOWN_PURPOSE, String::as_str)
                        .to_string(),
                    record: r,
                }
            })
            .collect();

        let export = HipaaExport {
            security_rule_compliance: SecurityRuleInfo {
                audit_controls: format!(
                    "45 CFR 164.312(b) - {}: {} records listed",
                    if records.is_empty() {
                        CONTROL_NOT_ASSESSED
                    } else {
                        CONTROL_IMPLEMENTED
                    },
                    records.len()
                ),
                integrity_controls: format!(
                    "45 CFR 164.312(c)(1) - {}: {}",
                    evidence.status, evidence.detail
                ),
                transmission_security: format!(
                    "45 CFR 164.312(e)(1) - {CONTROL_NOT_ASSESSED}: an export observes no \
                     transmission"
                ),
            },
            access_log,
        };

        Ok(serde_json::to_string_pretty(&export)?)
    }

    /// Formats an actor as (type, id).
    fn format_actor(actor: &Actor) -> (String, String) {
        match actor {
            Actor::System { component } => ("System".to_string(), component.clone()),
            Actor::User { user_id, .. } => ("User".to_string(), user_id.clone()),
            Actor::External { system_id } => ("External".to_string(), system_id.clone()),
        }
    }

    /// Formats an event type.
    fn format_event_type(event_type: &EventType) -> String {
        match event_type {
            EventType::AutomaticDecision => "AutomaticDecision".to_string(),
            EventType::DiscretionaryReview => "DiscretionaryReview".to_string(),
            EventType::HumanOverride => "HumanOverride".to_string(),
            EventType::Appeal => "Appeal".to_string(),
            EventType::StatuteModified => "StatuteModified".to_string(),
            EventType::SimulationRun => "SimulationRun".to_string(),
        }
    }

    /// Formats the decision outcome.
    fn format_outcome(record: &AuditRecord) -> String {
        match &record.result {
            crate::DecisionResult::Deterministic { effect_applied, .. } => {
                format!("Deterministic:{}", effect_applied)
            }
            crate::DecisionResult::RequiresDiscretion { issue, .. } => {
                format!("RequiresDiscretion:{}", issue)
            }
            crate::DecisionResult::Void { reason } => format!("Void:{}", reason),
            crate::DecisionResult::Overridden { .. } => "Overridden".to_string(),
        }
    }
}

/// Export metadata.
#[derive(Debug, Serialize, Deserialize)]
struct ExportMetadata {
    export_timestamp: DateTime<Utc>,
    record_count: usize,
    format: String,
    includes_context: bool,
    includes_actor_details: bool,
    includes_integrity_data: bool,
}

/// Removes the person a discretionary decision is assigned to, also inside
/// an override.
fn remove_assignee(result: &mut Value) {
    if let Value::Object(fields) = result {
        if let Some(Value::Object(discretion)) = fields.get_mut("RequiresDiscretion") {
            discretion.remove("assigned_to");
        }
        if let Some(Value::Object(overridden)) = fields.get_mut("Overridden") {
            for key in ["original_result", "new_result"] {
                if let Some(inner) = overridden.get_mut(key) {
                    remove_assignee(inner);
                }
            }
        }
    }
}

/// Writes `<name>value</name>` on its own line, escaped.
fn element(out: &mut String, indent: usize, name: &str, value: &str) {
    out.push_str(&format!(
        "{:indent$}<{name}>{}</{name}>\n",
        "",
        xml_escape(value)
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DecisionResult;
    use std::collections::HashMap;
    use uuid::Uuid;

    #[test]
    fn test_export_standard_csv() {
        let records = create_test_records();
        let config = ExportConfig::new(RegulatoryFormat::StandardCsv);
        let report = create_test_report();

        let output = RegulatoryExporter::export(&records, &config, &report).unwrap();
        assert!(output.contains("record_id,timestamp"));
        assert!(output.contains("AutomaticDecision"));
    }

    #[test]
    fn test_export_detailed_json() {
        let records = create_test_records();
        let config = ExportConfig::new(RegulatoryFormat::DetailedJson);
        let report = create_test_report();

        let output = RegulatoryExporter::export(&records, &config, &report).unwrap();
        assert!(output.contains("export_metadata"));
        assert!(output.contains("compliance_summary"));
        assert!(output.contains("audit_records"));
    }

    #[test]
    fn test_export_xml() {
        let records = create_test_records();
        let config = ExportConfig::new(RegulatoryFormat::Xml);
        let report = create_test_report();

        let output = RegulatoryExporter::export(&records, &config, &report).unwrap();
        assert!(output.contains("<?xml version=\"1.0\""));
        assert!(output.contains("<audit_log_export>"));
        assert!(output.contains("</audit_log_export>"));
    }

    fn profile() -> OrganisationProfile {
        OrganisationProfile::new("Example Agency", "dpo@example.org")
            .with_processing("benefit decisions", "Article 6(1)(e)", "seven years")
            .with_sox_control("CTL-7", "Decision audit trail", "Internal audit")
    }

    fn export(format: RegulatoryFormat, records: &[AuditRecord]) -> serde_json::Value {
        let text = RegulatoryExporter::export_with_profile(
            records,
            &ExportConfig::new(format),
            &create_test_report(),
            &profile(),
        )
        .expect("export");
        serde_json::from_str(&text).expect("json")
    }

    #[test]
    fn test_export_gdpr() {
        let records = create_test_records();
        let output = export(RegulatoryFormat::GdprCompliant, &records);
        assert_eq!(output["controller_information"]["name"], "Example Agency");
        assert_eq!(
            output["processing_activities"][0]["purpose"],
            "benefit decisions"
        );
        assert_eq!(output["legal_basis"], "Article 6(1)(e)");
    }

    #[test]
    fn statements_about_the_organisation_need_a_profile() {
        let records = create_test_records();
        let report = create_test_report();
        for format in [
            RegulatoryFormat::GdprCompliant,
            RegulatoryFormat::SoxCompliant,
        ] {
            let config = ExportConfig::new(format);
            let without = RegulatoryExporter::export(&records, &config, &report);
            assert!(without.expect_err("no profile").is_not_configured());
            let empty = OrganisationProfile::new("A", "B");
            let lacking =
                RegulatoryExporter::export_with_profile(&records, &config, &report, &empty);
            assert!(lacking.expect_err("no details").is_not_configured());
        }
    }

    #[test]
    fn test_export_sox() {
        // Two records that are not linked: the report claims integrity, the
        // chain does not have it.
        let records = create_test_records();
        let output = export(RegulatoryFormat::SoxCompliant, &records);
        assert_eq!(output["control_information"]["control_id"], "CTL-7");
        assert_eq!(output["control_effectiveness"]["integrity_verified"], false);
        assert_eq!(output["control_effectiveness"]["total_transactions"], 2);
    }

    #[test]
    fn hipaa_controls_are_what_the_records_show() {
        let chained: Vec<_> = (0..3).map(crate::chain::tests::sample).collect();
        let whole = export(RegulatoryFormat::HipaaCompliant, &chained[..1]);
        let controls = &whole["security_rule_compliance"];
        let text = |key: &str| controls[key].as_str().unwrap_or_default().to_string();
        assert!(text("integrity_controls").contains("Implemented: hash chain of 1"));
        assert!(text("transmission_security").contains(CONTROL_NOT_ASSESSED));
        let broken = export(RegulatoryFormat::HipaaCompliant, &create_test_records());
        assert!(
            broken["security_rule_compliance"]["integrity_controls"]
                .as_str()
                .unwrap_or_default()
                .contains(CONTROL_NOT_IMPLEMENTED)
        );
        assert_eq!(broken["access_log"][0]["purpose"], UNKNOWN_PURPOSE);
    }

    #[test]
    fn test_export_hipaa() {
        let records = create_test_records();
        let config = ExportConfig::new(RegulatoryFormat::HipaaCompliant);
        let report = create_test_report();

        let output = RegulatoryExporter::export(&records, &config, &report).unwrap();
        assert!(output.contains("security_rule_compliance"));
        assert!(output.contains("access_log"));
    }

    #[test]
    fn test_time_range_filter() {
        let records = create_test_records();
        let now = Utc::now();
        let config = ExportConfig::new(RegulatoryFormat::StandardCsv).with_time_range(
            now - chrono::Duration::hours(1),
            now + chrono::Duration::hours(1),
        );

        let filtered = config.filter_records(&records);
        assert!(!filtered.is_empty());
    }

    fn create_test_records() -> Vec<AuditRecord> {
        vec![
            AuditRecord::new(
                EventType::AutomaticDecision,
                Actor::System {
                    component: "test".to_string(),
                },
                "statute-1".to_string(),
                Uuid::new_v4(),
                DecisionContext::default(),
                DecisionResult::Deterministic {
                    effect_applied: "approved".to_string(),
                    parameters: HashMap::new(),
                },
                None,
            ),
            AuditRecord::new(
                EventType::DiscretionaryReview,
                Actor::User {
                    user_id: "user-123".to_string(),
                    role: "admin".to_string(),
                },
                "statute-2".to_string(),
                Uuid::new_v4(),
                DecisionContext::default(),
                DecisionResult::RequiresDiscretion {
                    issue: "complex case".to_string(),
                    narrative_hint: None,
                    assigned_to: Some("reviewer-1".to_string()),
                },
                None,
            ),
        ]
    }

    fn create_test_report() -> ComplianceReport {
        ComplianceReport {
            total_decisions: 2,
            automatic_decisions: 1,
            discretionary_decisions: 1,
            human_overrides: 0,
            integrity_verified: true,
            generated_at: Utc::now(),
        }
    }
}

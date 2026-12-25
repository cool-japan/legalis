//! Enhanced compliance features for multiple regulatory frameworks.
//!
//! This module provides compliance features for:
//! - CCPA (California Consumer Privacy Act)
//! - HIPAA (Health Insurance Portability and Accountability Act)
//! - SOX (Sarbanes-Oxley Act)
//! - ISO 27001 (Information Security Management)
//!
//! The HIPAA, SOX and ISO 27001 reports classify records only by what the
//! records and the caller's policies say ([`HipaaPolicy`], [`SoxPolicy`],
//! [`Iso27001Policy`]; metadata keys [`PHI_METADATA_KEY`],
//! [`DISCLOSURE_PURPOSE_METADATA_KEY`], [`SOX_FINANCIAL_METADATA_KEY`]).
//! Integrity is checked on the record hashes and links, retention against a
//! [`RetentionPolicy`]; what cannot be established is reported as such
//! (unclassified records, "Not assessed" controls, `false` flags) rather
//! than assumed. The `*_with` functions take the policy and the report
//! time; the 0.1.6 entry points use the default policies and the wall
//! clock. The CCPA reports state only what a [`CcpaPolicy`] says; without
//! one they are "not configured". Opt-outs are kept in a
//! [`CcpaOptOutRegister`].

mod ccpa;
mod policies;
#[cfg(test)]
mod tests_policies;

pub use ccpa::{CcpaOptOut, CcpaOptOutRegister, CcpaPolicy, LEGAL_HOLD_METADATA_KEY};
pub use policies::{
    CONTROL_IMPLEMENTED, CONTROL_NOT_ASSESSED, CONTROL_NOT_IMPLEMENTED,
    DISCLOSURE_PURPOSE_METADATA_KEY, HipaaPolicy, Iso27001Policy, PHI_METADATA_KEY,
    SOX_DUTY_METADATA_KEY, SOX_FINANCIAL_METADATA_KEY, SOX_TRANSACTION_METADATA_KEY, SoxPolicy,
    UNKNOWN_PURPOSE,
};

use crate::retention::RetentionPolicy;
use crate::tenant::RetentionComplianceStatus;
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

/// CCPA compliance manager.
pub struct CcpaCompliance;

impl CcpaCompliance {
    /// The access report (right to know) without a policy: the records are
    /// those of the subject, but the purpose reads "Not configured" and the
    /// retention period is 0.
    #[deprecated(
        since = "0.1.7",
        note = "states no purpose and no retention period; use generate_access_report_with"
    )]
    pub fn generate_access_report(records: &[AuditRecord], subject_id: Uuid) -> CcpaAccessReport {
        Self::access_report(
            records,
            subject_id,
            "Not configured (use generate_access_report_with)".to_string(),
            0,
            Utc::now(),
        )
    }

    /// The access report (right to know) on `subject_id`, dated `at`, with
    /// the business purpose and retention period of `policy`. The data
    /// categories are those present in the records.
    ///
    /// # Errors
    ///
    /// A "not configured" error when `policy` states no business purpose or
    /// no retention period.
    pub fn generate_access_report_with(
        records: &[AuditRecord],
        subject_id: Uuid,
        policy: &CcpaPolicy,
        at: DateTime<Utc>,
    ) -> AuditResult<CcpaAccessReport> {
        let purpose = policy
            .business_purpose()
            .ok_or_else(|| AuditError::not_configured("CCPA business purpose (CcpaPolicy)"))?;
        let retention = policy
            .retention_days()
            .ok_or_else(|| AuditError::not_configured("CCPA retention period (CcpaPolicy)"))?;
        Ok(Self::access_report(
            records,
            subject_id,
            purpose.to_string(),
            retention,
            at,
        ))
    }

    fn access_report(
        records: &[AuditRecord],
        subject_id: Uuid,
        business_purpose: String,
        retention_period_days: u32,
        at: DateTime<Utc>,
    ) -> CcpaAccessReport {
        let records: Vec<AuditRecord> = records
            .iter()
            .filter(|r| r.subject_id == subject_id)
            .cloned()
            .collect();
        CcpaAccessReport {
            subject_id,
            generated_at: at,
            total_records: records.len(),
            data_categories: Self::categorize_data(&records),
            business_purpose,
            retention_period_days,
            records,
        }
    }

    /// Always a "not configured" error: which records are exempt from
    /// deletion is the caller's policy
    /// ([`CcpaCompliance::process_deletion_request_with`]).
    ///
    /// # Errors
    ///
    /// Always.
    #[deprecated(
        since = "0.1.7",
        note = "has no exemptions to decide by; use process_deletion_request_with"
    )]
    pub fn process_deletion_request(
        _records: &[AuditRecord],
        _subject_id: Uuid,
    ) -> AuditResult<CcpaDeletionReport> {
        Err(AuditError::not_configured(
            "CCPA deletion exemptions (use process_deletion_request_with)",
        ))
    }

    /// Decides a deletion request (right to delete): which records of
    /// `subject_id` `policy` exempts at time `at`, and why (a record with
    /// several reasons counts under each). It deletes nothing.
    ///
    /// # Errors
    ///
    /// A "not configured" error when `policy` says nothing about exemptions
    /// ([`CcpaPolicy::without_exemptions`] says that there are none).
    pub fn process_deletion_request_with(
        records: &[AuditRecord],
        subject_id: Uuid,
        policy: &CcpaPolicy,
        at: DateTime<Utc>,
    ) -> AuditResult<CcpaDeletionReport> {
        if !policy.decides_exemptions() {
            return Err(AuditError::not_configured(
                "CCPA deletion exemptions (CcpaPolicy)",
            ));
        }
        let mut report = CcpaDeletionReport {
            subject_id,
            processed_at: at,
            deletable_count: 0,
            exempt_count: 0,
            exemption_reasons: HashMap::new(),
        };
        for record in records.iter().filter(|r| r.subject_id == subject_id) {
            let reasons = policy.exemptions(record, at);
            if reasons.is_empty() {
                report.deletable_count += 1;
            } else {
                report.exempt_count += 1;
            }
            for reason in reasons {
                *report.exemption_reasons.entry(reason).or_insert(0) += 1;
            }
        }
        Ok(report)
    }

    /// Records nothing: there is no register to write to. The status says
    /// "Not processed" and the effective date is the end of the calendar.
    #[deprecated(
        since = "0.1.7",
        note = "records nothing; use process_opt_out_request_with and a CcpaOptOutRegister"
    )]
    pub fn process_opt_out_request(subject_id: Uuid) -> CcpaOptOutReport {
        CcpaOptOutReport {
            subject_id,
            processed_at: Utc::now(),
            status: "Not processed: no opt-out register is configured".to_string(),
            effective_date: DateTime::<Utc>::MAX_UTC,
        }
    }

    /// Records the opt-out from sale of `subject_id` in `register`, as of
    /// `at`. A subject who had opted out already keeps the first date.
    /// Whoever sells data has to ask [`CcpaOptOutRegister::is_opted_out`].
    ///
    /// # Errors
    ///
    /// As [`CcpaOptOutRegister::opt_out`]; nothing is recorded then.
    pub fn process_opt_out_request_with(
        register: &mut CcpaOptOutRegister,
        subject_id: Uuid,
        at: DateTime<Utc>,
    ) -> AuditResult<CcpaOptOutReport> {
        let entry = register.opt_out(subject_id, at)?;
        Ok(CcpaOptOutReport {
            subject_id,
            processed_at: at,
            status: "Opted out of data sale".to_string(),
            effective_date: entry.since,
        })
    }

    fn categorize_data(records: &[AuditRecord]) -> Vec<String> {
        let mut categories = Vec::new();
        if !records.is_empty() {
            categories.push("Decision Records".to_string());
        }
        if records.iter().any(|r| !r.context.attributes.is_empty()) {
            categories.push("Personal Attributes".to_string());
        }
        categories
    }
}

/// CCPA access report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CcpaAccessReport {
    pub subject_id: Uuid,
    pub generated_at: DateTime<Utc>,
    pub total_records: usize,
    pub data_categories: Vec<String>,
    pub business_purpose: String,
    pub retention_period_days: u32,
    pub records: Vec<AuditRecord>,
}

/// CCPA deletion report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CcpaDeletionReport {
    pub subject_id: Uuid,
    pub processed_at: DateTime<Utc>,
    pub deletable_count: usize,
    pub exempt_count: usize,
    pub exemption_reasons: HashMap<String, usize>,
}

/// CCPA opt-out report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CcpaOptOutReport {
    pub subject_id: Uuid,
    pub processed_at: DateTime<Utc>,
    pub status: String,
    pub effective_date: DateTime<Utc>,
}

/// HIPAA compliance manager.
pub struct HipaaCompliance;

impl HipaaCompliance {
    /// Generates the HIPAA audit trail report with the default
    /// [`HipaaPolicy`]: only records whose metadata says `phi=true` count as
    /// PHI access (see [`HipaaCompliance::generate_audit_report_with`]).
    pub fn generate_audit_report(records: &[AuditRecord]) -> HipaaAuditReport {
        Self::generate_audit_report_with(records, &HipaaPolicy::default(), Utc::now())
    }

    /// Generates the HIPAA audit trail report under `policy`, dated `at`.
    ///
    /// `total_access_events` counts records that involve PHI,
    /// `total_disclosures` the PHI disclosures to external parties, and
    /// `disclosure_purposes` groups those by the purpose their records name
    /// ([`UNKNOWN_PURPOSE`] when none). `compliance_status` reports records
    /// without a PHI classification and disclosures without a purpose
    /// instead of treating them as settled.
    #[must_use]
    pub fn generate_audit_report_with(
        records: &[AuditRecord],
        policy: &HipaaPolicy,
        at: DateTime<Utc>,
    ) -> HipaaAuditReport {
        let access_events: Vec<_> = records
            .iter()
            .filter(|r| policy.classify_phi(r) == Some(true))
            .collect();
        let unclassified = records
            .iter()
            .filter(|r| policy.classify_phi(r).is_none())
            .count();
        let disclosures: Vec<_> = records.iter().filter(|r| policy.is_disclosure(r)).collect();
        let disclosure_purposes = Self::aggregate_purposes(&disclosures, policy);

        HipaaAuditReport {
            generated_at: at,
            total_access_events: access_events.len(),
            total_disclosures: disclosures.len(),
            access_by_user: Self::aggregate_by_actor(&access_events),
            compliance_status: Self::check_compliance_status(
                &access_events,
                unclassified,
                disclosure_purposes
                    .get(UNKNOWN_PURPOSE)
                    .copied()
                    .unwrap_or(0),
            ),
            disclosure_purposes,
        }
    }

    /// Generates the accounting of disclosures (45 CFR 164.528) for one
    /// subject with the default [`HipaaPolicy`].
    pub fn accounting_of_disclosures(
        records: &[AuditRecord],
        subject_id: Uuid,
    ) -> HipaaDisclosureAccounting {
        Self::accounting_of_disclosures_with(
            records,
            subject_id,
            &HipaaPolicy::default(),
            Utc::now(),
        )
    }

    /// The accounting of disclosures under `policy`, dated `at`: the PHI
    /// disclosures of the subject to external parties, except those whose
    /// purpose is exempt (treatment, payment, health care operations by
    /// default). Each entry carries the purpose its record names.
    #[must_use]
    pub fn accounting_of_disclosures_with(
        records: &[AuditRecord],
        subject_id: Uuid,
        policy: &HipaaPolicy,
        at: DateTime<Utc>,
    ) -> HipaaDisclosureAccounting {
        let disclosures: Vec<_> = records
            .iter()
            .filter(|r| r.subject_id == subject_id)
            .filter(|r| policy.is_disclosure(r))
            .filter(|r| !policy.is_accounting_exempt(r))
            .collect();

        HipaaDisclosureAccounting {
            subject_id,
            generated_at: at,
            disclosure_count: disclosures.len(),
            disclosures: disclosures
                .into_iter()
                .map(|r| Self::create_disclosure_entry(r, policy))
                .collect(),
        }
    }

    fn aggregate_by_actor(records: &[&AuditRecord]) -> HashMap<String, usize> {
        let mut map = HashMap::new();
        for record in records {
            let actor_id = match &record.actor {
                crate::Actor::System { component } => format!("system:{}", component),
                crate::Actor::User { user_id, .. } => format!("user:{}", user_id),
                crate::Actor::External { system_id } => format!("external:{}", system_id),
            };
            *map.entry(actor_id).or_insert(0) += 1;
        }
        map
    }

    fn aggregate_purposes(
        records: &[&AuditRecord],
        policy: &HipaaPolicy,
    ) -> HashMap<String, usize> {
        let mut map = HashMap::new();
        for record in records {
            *map.entry(policy.purpose(record)).or_insert(0) += 1;
        }
        map
    }

    fn check_compliance_status(
        access_events: &[&AuditRecord],
        unclassified: usize,
        disclosures_without_purpose: usize,
    ) -> String {
        let mut gaps = Vec::new();
        if unclassified > 0 {
            gaps.push(format!(
                "{unclassified} record(s) without a PHI classification (metadata '{PHI_METADATA_KEY}')"
            ));
        }
        if disclosures_without_purpose > 0 {
            gaps.push(format!(
                "{disclosures_without_purpose} disclosure(s) without a purpose (metadata '{DISCLOSURE_PURPOSE_METADATA_KEY}')"
            ));
        }
        if !gaps.is_empty() {
            format!("Incomplete: {}", gaps.join("; "))
        } else if access_events.is_empty() {
            "No PHI access recorded".to_string()
        } else {
            "Audit trail complete".to_string()
        }
    }

    fn create_disclosure_entry(record: &AuditRecord, policy: &HipaaPolicy) -> HipaaDisclosure {
        HipaaDisclosure {
            date: record.timestamp,
            recipient: match &record.actor {
                crate::Actor::External { system_id } => system_id.clone(),
                _ => "Unknown".to_string(),
            },
            purpose: policy.purpose(record),
            description: format!("Decision: {}", record.statute_id),
        }
    }
}

/// HIPAA audit report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HipaaAuditReport {
    pub generated_at: DateTime<Utc>,
    pub total_access_events: usize,
    pub total_disclosures: usize,
    pub access_by_user: HashMap<String, usize>,
    pub disclosure_purposes: HashMap<String, usize>,
    pub compliance_status: String,
}

/// HIPAA disclosure accounting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HipaaDisclosureAccounting {
    pub subject_id: Uuid,
    pub generated_at: DateTime<Utc>,
    pub disclosure_count: usize,
    pub disclosures: Vec<HipaaDisclosure>,
}

/// A single HIPAA disclosure.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HipaaDisclosure {
    pub date: DateTime<Utc>,
    pub recipient: String,
    pub purpose: String,
    pub description: String,
}

/// SOX compliance manager.
pub struct SoxCompliance;

impl SoxCompliance {
    /// Generates the SOX report for financial controls with the default
    /// [`SoxPolicy`]: only records whose metadata says `sox_financial=true`
    /// are financial-control decisions (see
    /// [`SoxCompliance::generate_control_report_with`]).
    pub fn generate_control_report(records: &[AuditRecord]) -> SoxControlReport {
        Self::generate_control_report_with(records, &SoxPolicy::default(), Utc::now())
    }

    /// Generates the SOX report for the decisions `policy` classifies as
    /// financial controls, dated `at`.
    ///
    /// `control_effectiveness` is "Not assessed" without such decisions;
    /// otherwise "Effective" (override rate below 5 % and no segregation
    /// violation), "Needs review" (below 15 %) or "Weak controls". What the
    /// verdict leaves out follows in parentheses: the number of
    /// unclassified records ([`SoxPolicy::classify_financial`]) and that
    /// segregation of duties was not assessed.
    #[must_use]
    pub fn generate_control_report_with(
        records: &[AuditRecord],
        policy: &SoxPolicy,
        at: DateTime<Utc>,
    ) -> SoxControlReport {
        let financial_decisions: Vec<_> = records
            .iter()
            .filter(|r| policy.is_financial(r))
            .cloned()
            .collect();

        let override_rate = Self::calculate_override_rate(&financial_decisions);
        let segregation = Self::detect_segregation_violations(&financial_decisions, policy, at);
        let unclassified = records
            .iter()
            .filter(|r| policy.classify_financial(r).is_none())
            .count();
        let control_effectiveness = Self::assess_control_effectiveness(
            financial_decisions.len(),
            override_rate,
            segregation.as_deref(),
            unclassified,
        );

        SoxControlReport {
            generated_at: at,
            total_financial_decisions: financial_decisions.len(),
            automatic_decisions: financial_decisions
                .iter()
                .filter(|r| matches!(r.result, crate::DecisionResult::Deterministic { .. }))
                .count(),
            manual_overrides: financial_decisions
                .iter()
                .filter(|r| matches!(r.result, crate::DecisionResult::Overridden { .. }))
                .count(),
            override_rate,
            segregation_violations: segregation.unwrap_or_default(),
            control_effectiveness,
        }
    }

    /// [`SoxCompliance::validate_segregation_of_duties_with`] with the
    /// default policy, which knows no conflicting duties: the status is
    /// always "Not assessed".
    pub fn validate_segregation_of_duties(records: &[AuditRecord]) -> SoxSegregationReport {
        Self::validate_segregation_of_duties_with(records, &SoxPolicy::default(), Utc::now())
    }

    /// Checks that no user performed two conflicting duties
    /// ([`SoxPolicy::with_conflicting_duties`]) on the same transaction.
    /// The status is "Not assessed" when the policy names no conflicting
    /// duties or no record shows one of them.
    #[must_use]
    pub fn validate_segregation_of_duties_with(
        records: &[AuditRecord],
        policy: &SoxPolicy,
        at: DateTime<Utc>,
    ) -> SoxSegregationReport {
        let found = Self::detect_segregation_violations(records, policy, at);
        let compliance_status = match &found {
            None => CONTROL_NOT_ASSESSED,
            Some(violations) if violations.is_empty() => "Compliant",
            Some(_) => "Violations detected",
        }
        .to_string();
        let violations = found.unwrap_or_default();
        SoxSegregationReport {
            generated_at: at,
            total_violations: violations.len(),
            violations,
            compliance_status,
        }
    }

    fn calculate_override_rate(records: &[AuditRecord]) -> f64 {
        if records.is_empty() {
            return 0.0;
        }
        let overrides = records
            .iter()
            .filter(|r| matches!(r.result, crate::DecisionResult::Overridden { .. }))
            .count();
        (overrides as f64 / records.len() as f64) * 100.0
    }

    /// One violation per user, transaction and conflicting pair; `None` when
    /// there is nothing to assess.
    fn detect_segregation_violations(
        records: &[AuditRecord],
        policy: &SoxPolicy,
        at: DateTime<Utc>,
    ) -> Option<Vec<SoxViolation>> {
        let mut assessed = false;
        // (user, transaction) -> duty -> number of records.
        let mut performed: BTreeMap<(&str, String), BTreeMap<&str, usize>> = BTreeMap::new();
        for record in records {
            let duty = policy.duty(record);
            if !policy.has_conflicts(duty) {
                continue;
            }
            assessed = true;
            if let crate::Actor::User { user_id, .. } = &record.actor {
                *performed
                    .entry((user_id, policy.transaction(record)))
                    .or_default()
                    .entry(duty)
                    .or_insert(0) += 1;
            }
        }
        if !assessed {
            return None;
        }
        let mut violations = Vec::new();
        for ((actor, transaction), duties) in &performed {
            for (one, other) in policy.conflicting_duties() {
                if let (Some(a), Some(b)) = (duties.get(one), duties.get(other)) {
                    violations.push(SoxViolation {
                        violation_type: format!(
                            "Conflicting duties '{one}' and '{other}' on transaction {transaction}"
                        ),
                        actor: (*actor).to_string(),
                        record_count: a + b,
                        detected_at: at,
                    });
                }
            }
        }
        Some(violations)
    }

    fn assess_control_effectiveness(
        decisions: usize,
        override_rate: f64,
        segregation: Option<&[SoxViolation]>,
        unclassified: usize,
    ) -> String {
        let verdict = if decisions == 0 {
            CONTROL_NOT_ASSESSED
        } else if override_rate >= 15.0 {
            "Weak controls"
        } else if override_rate >= 5.0 || segregation.is_some_and(|v| !v.is_empty()) {
            "Needs review"
        } else {
            "Effective"
        };
        let mut open = Vec::new();
        if unclassified > 0 {
            let s = if unclassified == 1 { "" } else { "s" };
            open.push(format!("{unclassified} unclassified record{s}"));
        }
        if segregation.is_none() {
            open.push("segregation of duties not assessed".to_string());
        }
        if open.is_empty() {
            verdict.to_string()
        } else {
            format!("{verdict} ({})", open.join("; "))
        }
    }
}

/// SOX control report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoxControlReport {
    pub generated_at: DateTime<Utc>,
    pub total_financial_decisions: usize,
    pub automatic_decisions: usize,
    pub manual_overrides: usize,
    pub override_rate: f64,
    pub segregation_violations: Vec<SoxViolation>,
    pub control_effectiveness: String,
}

/// SOX segregation report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoxSegregationReport {
    pub generated_at: DateTime<Utc>,
    pub total_violations: usize,
    pub violations: Vec<SoxViolation>,
    pub compliance_status: String,
}

/// A SOX violation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SoxViolation {
    pub violation_type: String,
    pub actor: String,
    pub record_count: usize,
    pub detected_at: DateTime<Utc>,
}

/// ISO 27001 compliance manager.
pub struct Iso27001Compliance;

impl Iso27001Compliance {
    /// Generates the ISO 27001 audit trail report with the default
    /// [`Iso27001Policy`] (no retention policy, so `retention_compliant` is
    /// `false`: compliance cannot be shown without one). See
    /// [`Iso27001Compliance::generate_audit_report_with`].
    pub fn generate_audit_report(records: &[AuditRecord]) -> Iso27001AuditReport {
        Self::generate_audit_report_with(records, &Iso27001Policy::default(), Utc::now())
    }

    /// Generates the ISO 27001 audit trail report under `policy`, dated
    /// `at`.
    ///
    /// `integrity_verified` is the result of
    /// [`Iso27001Compliance::verify_log_integrity_from`] with the policy's
    /// chain anchor (false for an empty set, a tampered record, a broken
    /// link, missing oldest records or a 0.1.6 legacy hash).
    /// `retention_compliant` is true only when `policy` has a retention
    /// policy and no record is held past it at `at`.
    #[must_use]
    pub fn generate_audit_report_with(
        records: &[AuditRecord],
        policy: &Iso27001Policy,
        at: DateTime<Utc>,
    ) -> Iso27001AuditReport {
        let security_events = Self::identify_security_events(records);
        let access_control_events = Self::identify_access_control_events(records);

        Iso27001AuditReport {
            generated_at: at,
            total_events: records.len(),
            security_events: security_events.len(),
            access_control_events: access_control_events.len(),
            event_categories: Self::categorize_events(records),
            integrity_verified: Self::verify_log_integrity_from(records, policy.chain_anchor())
                .is_ok(),
            retention_compliant: policy
                .retention()
                .is_some_and(|p| Self::retention_status(records, p, at).compliant),
        }
    }

    /// Assesses the information security controls with the default
    /// [`Iso27001Policy`]. See
    /// [`Iso27001Compliance::validate_security_controls_with`].
    pub fn validate_security_controls(records: &[AuditRecord]) -> Iso27001ControlReport {
        Self::validate_security_controls_with(records, &Iso27001Policy::default(), Utc::now())
    }

    /// Assesses four Annex A controls from the evidence in the records:
    ///
    /// * A.12.4.1 Event logging: implemented when records exist;
    /// * A.12.4.2 Protection of log information: implemented when
    ///   [`Iso27001Compliance::verify_log_integrity_from`] succeeds with the
    ///   policy's chain anchor;
    /// * A.12.4.3 Administrator and operator logs: implemented when records
    ///   of administrators or operators exist ([`Iso27001Policy`] roles);
    /// * A.18.1.3 Protection of records: implemented when no record is held
    ///   past the retention policy at `at`; not assessed without a policy.
    ///
    /// The overall status is "Compliant" only when all four are
    /// implemented.
    #[must_use]
    pub fn validate_security_controls_with(
        records: &[AuditRecord],
        policy: &Iso27001Policy,
        at: DateTime<Utc>,
    ) -> Iso27001ControlReport {
        let controls = Self::assess_controls(records, policy, at);
        let overall_status = Self::determine_overall_status(&controls);

        Iso27001ControlReport {
            generated_at: at,
            total_controls_assessed: controls.len(),
            controls,
            overall_status,
        }
    }

    /// Verifies the records as a whole hash chain: every record's own hash
    /// ([`crate::chain::verify_record`]), every link to the record before
    /// it, and a first record without a previous hash (the start of the
    /// log), so that removing the oldest records is detected. Returns the
    /// number of records checked. A later part of a log is checked with
    /// [`Iso27001Compliance::verify_log_integrity_from`].
    ///
    /// # Errors
    ///
    /// As [`Iso27001Compliance::verify_log_integrity_from`].
    pub fn verify_log_integrity(records: &[AuditRecord]) -> AuditResult<usize> {
        Self::verify_log_integrity_from(records, None)
    }

    /// [`Iso27001Compliance::verify_log_integrity`] for a part of a log:
    /// the first record must link to `anchor`, the `record_hash` of the
    /// record before the part, taken from a trusted source (a signed or
    /// time-stamped chain head, an earlier verified report). `None` means
    /// the part starts the log.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an empty set; the errors of
    /// [`crate::chain::verify_record`] (tampering, 0.1.6 legacy hashes);
    /// [`AuditError::TamperDetected`] for a broken link, including a first
    /// record that does not link to `anchor`.
    pub fn verify_log_integrity_from(
        records: &[AuditRecord],
        anchor: Option<&str>,
    ) -> AuditResult<usize> {
        if records.is_empty() {
            return Err(AuditError::InvalidRecord(
                "no records to verify".to_string(),
            ));
        }
        let mut previous: Option<&str> = anchor;
        for (position, record) in records.iter().enumerate() {
            crate::chain::verify_record(record)?;
            if record.previous_hash.as_deref() != previous {
                return Err(AuditError::TamperDetected(format!(
                    "record {} (position {position}) does not link to the record before it",
                    record.id
                )));
            }
            previous = Some(&record.record_hash);
        }
        Ok(records.len())
    }

    /// Retention compliance of `records` against `policy` at `at`: the
    /// records held past [`RetentionPolicy::max_age`] that no exemption
    /// covers.
    #[must_use]
    pub fn retention_status(
        records: &[AuditRecord],
        policy: &RetentionPolicy,
        at: DateTime<Utc>,
    ) -> RetentionComplianceStatus {
        let overdue = records
            .iter()
            .filter(|r| !policy.should_retain_at(r, at))
            .count();
        RetentionComplianceStatus {
            max_age_days: policy.max_age.num_days(),
            overdue_records: overdue,
            compliant: overdue == 0,
        }
    }

    fn identify_security_events(records: &[AuditRecord]) -> Vec<&AuditRecord> {
        records
            .iter()
            .filter(|r| matches!(r.event_type, crate::EventType::HumanOverride))
            .collect()
    }

    fn identify_access_control_events(records: &[AuditRecord]) -> Vec<&AuditRecord> {
        records
            .iter()
            .filter(|r| !matches!(r.actor, crate::Actor::System { .. }))
            .collect()
    }

    fn categorize_events(records: &[AuditRecord]) -> HashMap<String, usize> {
        let mut categories = HashMap::new();
        for record in records {
            let category = match record.event_type {
                crate::EventType::AutomaticDecision => "Automatic",
                crate::EventType::HumanOverride => "Override",
                crate::EventType::Appeal => "Appeal",
                _ => "Other",
            };
            *categories.entry(category.to_string()).or_insert(0) += 1;
        }
        categories
    }

    fn assess_controls(
        records: &[AuditRecord],
        policy: &Iso27001Policy,
        at: DateTime<Utc>,
    ) -> Vec<Iso27001Control> {
        let status = |ok: bool| {
            if ok {
                CONTROL_IMPLEMENTED
            } else {
                CONTROL_NOT_IMPLEMENTED
            }
        };
        let integrity = Self::verify_log_integrity_from(records, policy.chain_anchor());
        let admin_records = records.iter().filter(|r| policy.is_admin_action(r)).count();
        let (retention_state, retained) = match policy.retention() {
            None => (CONTROL_NOT_ASSESSED, 0),
            Some(p) => {
                let s = Self::retention_status(records, p, at);
                (
                    if records.is_empty() {
                        CONTROL_NOT_ASSESSED
                    } else {
                        status(s.compliant)
                    },
                    records.len() - s.overdue_records,
                )
            }
        };
        vec![
            Iso27001Control {
                control_id: "A.12.4.1".to_string(),
                name: "Event logging".to_string(),
                status: status(!records.is_empty()).to_string(),
                evidence_count: records.len(),
            },
            Iso27001Control {
                control_id: "A.12.4.2".to_string(),
                name: "Protection of log information".to_string(),
                status: if records.is_empty() {
                    CONTROL_NOT_ASSESSED
                } else {
                    status(integrity.is_ok())
                }
                .to_string(),
                evidence_count: integrity.unwrap_or(0),
            },
            Iso27001Control {
                control_id: "A.12.4.3".to_string(),
                name: "Administrator and operator logs".to_string(),
                status: status(admin_records > 0).to_string(),
                evidence_count: admin_records,
            },
            Iso27001Control {
                control_id: "A.18.1.3".to_string(),
                name: "Protection of records".to_string(),
                status: retention_state.to_string(),
                evidence_count: retained,
            },
        ]
    }

    fn determine_overall_status(controls: &[Iso27001Control]) -> String {
        if controls.iter().all(|c| c.status == CONTROL_IMPLEMENTED) {
            "Compliant".to_string()
        } else {
            "Partial compliance".to_string()
        }
    }
}

/// ISO 27001 audit report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Iso27001AuditReport {
    pub generated_at: DateTime<Utc>,
    pub total_events: usize,
    pub security_events: usize,
    pub access_control_events: usize,
    pub event_categories: HashMap<String, usize>,
    pub integrity_verified: bool,
    pub retention_compliant: bool,
}

/// ISO 27001 control report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Iso27001ControlReport {
    pub generated_at: DateTime<Utc>,
    pub total_controls_assessed: usize,
    pub controls: Vec<Iso27001Control>,
    pub overall_status: String,
}

/// An ISO 27001 control.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Iso27001Control {
    pub control_id: String,
    pub name: String,
    pub status: String,
    pub evidence_count: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap as StdHashMap;

    fn create_test_record(subject_id: Uuid) -> AuditRecord {
        AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            "statute-1".to_string(),
            subject_id,
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: StdHashMap::new(),
            },
            None,
        )
    }

    #[test]
    fn test_hipaa_audit_report() {
        let mut record = create_test_record(Uuid::new_v4());
        record.context.metadata.insert("phi".into(), "true".into());
        let report = HipaaCompliance::generate_audit_report(&[record]);
        assert!(report.total_access_events > 0);
    }

    #[test]
    fn test_hipaa_disclosure_accounting() {
        let subject_id = Uuid::new_v4();
        let mut record = create_test_record(subject_id);
        record.actor = Actor::External {
            system_id: "external-system".to_string(),
        };
        record.context.metadata.insert("phi".into(), "true".into());
        let records = vec![record];

        let report = HipaaCompliance::accounting_of_disclosures(&records, subject_id);
        assert_eq!(report.subject_id, subject_id);
        assert_eq!(report.disclosure_count, 1);
    }

    #[test]
    fn test_sox_control_report() {
        let records = vec![create_test_record(Uuid::new_v4())];
        let report = SoxCompliance::generate_control_report(&records);
        assert!(!report.control_effectiveness.is_empty());
    }

    #[test]
    fn test_sox_segregation_validation() {
        let records = vec![create_test_record(Uuid::new_v4())];
        let report = SoxCompliance::validate_segregation_of_duties(&records);
        assert!(!report.compliance_status.is_empty());
    }

    #[test]
    fn test_iso27001_audit_report() {
        let records = vec![create_test_record(Uuid::new_v4())];
        let report = Iso27001Compliance::generate_audit_report(&records);
        assert_eq!(report.total_events, 1);
        assert!(report.integrity_verified);
    }

    #[test]
    fn pretence_unclassified_records_are_not_phi_access() {
        let report = HipaaCompliance::generate_audit_report(&[create_test_record(Uuid::new_v4())]);
        assert_eq!(report.total_access_events, 0);
    }

    #[test]
    fn pretence_disclosure_purpose_is_read_from_the_record() {
        let mut r = create_test_record(Uuid::new_v4());
        r.actor = Actor::External {
            system_id: "registry".into(),
        };
        r.context
            .metadata
            .insert("disclosure_purpose".into(), "public health".into());
        r.context.metadata.insert("phi".into(), "true".into());
        let report = HipaaCompliance::generate_audit_report(&[r]);
        assert_eq!(report.disclosure_purposes.get("public health"), Some(&1));
    }

    #[test]
    fn pretence_sox_tagged_statute_is_financial() {
        let mut r = create_test_record(Uuid::new_v4());
        r.context
            .metadata
            .insert("sox_financial".into(), "true".into());
        assert_eq!(
            SoxCompliance::generate_control_report(&[r]).total_financial_decisions,
            1
        );
    }

    #[test]
    fn pretence_tampered_records_are_not_integrity_verified() {
        let mut r = create_test_record(Uuid::new_v4());
        r.statute_id = "edited".into();
        assert!(!Iso27001Compliance::generate_audit_report(&[r]).integrity_verified);
    }

    #[test]
    fn pretence_retention_is_not_assumed() {
        let r = create_test_record(Uuid::new_v4());
        assert!(!Iso27001Compliance::generate_audit_report(&[r]).retention_compliant);
    }

    #[test]
    fn pretence_no_admin_records_is_not_implemented() {
        let report =
            Iso27001Compliance::validate_security_controls(&[create_test_record(Uuid::new_v4())]);
        let a1243 = report
            .controls
            .iter()
            .find(|c| c.control_id == "A.12.4.3")
            .unwrap();
        assert_eq!(a1243.status, "Not implemented");
    }

    #[test]
    fn test_iso27001_control_validation() {
        let records = vec![create_test_record(Uuid::new_v4())];
        let report = Iso27001Compliance::validate_security_controls(&records);
        assert!(report.total_controls_assessed > 0);
        assert!(!report.overall_status.is_empty());
    }
}

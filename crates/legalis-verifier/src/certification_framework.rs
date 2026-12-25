//! Certification Framework Module
//!
//! Checks what legal statutes state against the controls of:
//! - ISO 27001 (Information Security Management)
//! - SOC 2 Type II (Service Organization Controls)
//! - GDPR (General Data Protection Regulation)
//!
//! [`controls`] documents how each control is decided: from named effect
//! parameters, required attributes and declared mappings, never from the
//! absence of a finding. A control that could not be judged is reported as
//! not checked and prevents compliance. This is a check of statute texts,
//! not an audit of an organisation.
//!
//! # Examples
//!
//! ```
//! use legalis_verifier::certification_framework::*;
//! use legalis_core::Statute;
//!
//! let statutes = vec![/* your statutes */];
//! let config = CertificationConfig::default();
//! let certifier = CertificationFramework::new(config);
//!
//! let iso_result = certifier.verify_iso27001(&statutes);
//! let soc2_result = certifier.verify_soc2_type2(&statutes);
//! let gdpr_result = certifier.verify_gdpr(&statutes);
//! ```

use legalis_core::Statute;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub mod attestation;
pub mod controls;
mod lexicon;

pub use controls::{ControlAssessment, ControlStatus};

/// Configuration for certification framework
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CertificationConfig {
    /// Enable ISO 27001 verification
    pub enable_iso27001: bool,
    /// Enable SOC 2 Type II verification
    pub enable_soc2: bool,
    /// Enable GDPR verification
    pub enable_gdpr: bool,
    /// Strictness level (0.0-1.0). Without effect since 0.1.7: compliance
    /// needs every control to be satisfied (0.1.6 accepted a score of 80
    /// times this level in spite of violations).
    pub strictness_level: f64,
    /// Declared controls: a control id (such as `ISO27001:A.7`, see
    /// [`ISO27001Control::control_id`], [`SOC2Criteria::control_id`] and
    /// [`GDPRPrinciple::control_id`]) and the ids of the statutes that
    /// implement it (see [`controls`])
    pub custom_controls: HashMap<String, Vec<String>>,
}

impl Default for CertificationConfig {
    fn default() -> Self {
        Self {
            enable_iso27001: true,
            enable_soc2: true,
            enable_gdpr: true,
            strictness_level: 0.8,
            custom_controls: HashMap::new(),
        }
    }
}

/// ISO 27001 control domain
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ISO27001Control {
    /// A.5 Information Security Policies
    InformationSecurityPolicies,
    /// A.6 Organization of Information Security
    OrganizationOfInformationSecurity,
    /// A.7 Human Resource Security
    HumanResourceSecurity,
    /// A.8 Asset Management
    AssetManagement,
    /// A.9 Access Control
    AccessControl,
    /// A.10 Cryptography
    Cryptography,
    /// A.11 Physical and Environmental Security
    PhysicalAndEnvironmentalSecurity,
    /// A.12 Operations Security
    OperationsSecurity,
    /// A.13 Communications Security
    CommunicationsSecurity,
    /// A.14 System Acquisition, Development and Maintenance
    SystemAcquisitionDevelopmentMaintenance,
    /// A.15 Supplier Relationships
    SupplierRelationships,
    /// A.16 Information Security Incident Management
    InformationSecurityIncidentManagement,
    /// A.17 Information Security Aspects of Business Continuity Management
    BusinessContinuityManagement,
    /// A.18 Compliance
    Compliance,
}

impl std::fmt::Display for ISO27001Control {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ISO27001Control::InformationSecurityPolicies => {
                write!(f, "A.5 Information Security Policies")
            }
            ISO27001Control::OrganizationOfInformationSecurity => {
                write!(f, "A.6 Organization of Information Security")
            }
            ISO27001Control::HumanResourceSecurity => {
                write!(f, "A.7 Human Resource Security")
            }
            ISO27001Control::AssetManagement => write!(f, "A.8 Asset Management"),
            ISO27001Control::AccessControl => write!(f, "A.9 Access Control"),
            ISO27001Control::Cryptography => write!(f, "A.10 Cryptography"),
            ISO27001Control::PhysicalAndEnvironmentalSecurity => {
                write!(f, "A.11 Physical and Environmental Security")
            }
            ISO27001Control::OperationsSecurity => write!(f, "A.12 Operations Security"),
            ISO27001Control::CommunicationsSecurity => {
                write!(f, "A.13 Communications Security")
            }
            ISO27001Control::SystemAcquisitionDevelopmentMaintenance => {
                write!(f, "A.14 System Acquisition, Development and Maintenance")
            }
            ISO27001Control::SupplierRelationships => write!(f, "A.15 Supplier Relationships"),
            ISO27001Control::InformationSecurityIncidentManagement => {
                write!(f, "A.16 Information Security Incident Management")
            }
            ISO27001Control::BusinessContinuityManagement => {
                write!(f, "A.17 Business Continuity Management")
            }
            ISO27001Control::Compliance => write!(f, "A.18 Compliance"),
        }
    }
}

/// SOC 2 Trust Service Criteria
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SOC2Criteria {
    /// Security - Protection against unauthorized access
    Security,
    /// Availability - System availability for operation and use
    Availability,
    /// Processing Integrity - System processing is complete, valid, accurate, timely
    ProcessingIntegrity,
    /// Confidentiality - Confidential information is protected
    Confidentiality,
    /// Privacy - Personal information is collected, used, retained, disclosed appropriately
    Privacy,
}

impl std::fmt::Display for SOC2Criteria {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SOC2Criteria::Security => write!(f, "Security"),
            SOC2Criteria::Availability => write!(f, "Availability"),
            SOC2Criteria::ProcessingIntegrity => write!(f, "Processing Integrity"),
            SOC2Criteria::Confidentiality => write!(f, "Confidentiality"),
            SOC2Criteria::Privacy => write!(f, "Privacy"),
        }
    }
}

/// GDPR principles
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GDPRPrinciple {
    /// Lawfulness, fairness and transparency
    LawfulnessFairnessTransparency,
    /// Purpose limitation
    PurposeLimitation,
    /// Data minimization
    DataMinimization,
    /// Accuracy
    Accuracy,
    /// Storage limitation
    StorageLimitation,
    /// Integrity and confidentiality
    IntegrityAndConfidentiality,
    /// Accountability
    Accountability,
}

impl std::fmt::Display for GDPRPrinciple {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GDPRPrinciple::LawfulnessFairnessTransparency => {
                write!(f, "Lawfulness, Fairness and Transparency")
            }
            GDPRPrinciple::PurposeLimitation => write!(f, "Purpose Limitation"),
            GDPRPrinciple::DataMinimization => write!(f, "Data Minimization"),
            GDPRPrinciple::Accuracy => write!(f, "Accuracy"),
            GDPRPrinciple::StorageLimitation => write!(f, "Storage Limitation"),
            GDPRPrinciple::IntegrityAndConfidentiality => {
                write!(f, "Integrity and Confidentiality")
            }
            GDPRPrinciple::Accountability => write!(f, "Accountability"),
        }
    }
}

/// Compliance violation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComplianceViolation {
    /// Statute ID that violated the control/criteria/principle
    pub statute_id: String,
    /// Description of the violation
    pub description: String,
    /// Severity (0-10, higher is more severe)
    pub severity: u8,
    /// Recommendation for remediation
    pub recommendation: String,
    /// References to relevant sections
    pub references: Vec<String>,
}

/// ISO 27001 verification result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ISO27001Result {
    /// Overall compliance score (0-100)
    pub compliance_score: f64,
    /// Controls satisfied
    pub satisfied_controls: Vec<ISO27001Control>,
    /// Violations by control
    pub violations: HashMap<ISO27001Control, Vec<ComplianceViolation>>,
    /// Is compliant (score >= threshold)
    pub is_compliant: bool,
    /// Verification timestamp
    pub timestamp: String,
}

/// SOC 2 Type II verification result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SOC2Type2Result {
    /// Overall compliance score (0-100)
    pub compliance_score: f64,
    /// Criteria satisfied
    pub satisfied_criteria: Vec<SOC2Criteria>,
    /// Violations by criteria
    pub violations: HashMap<SOC2Criteria, Vec<ComplianceViolation>>,
    /// Is compliant (score >= threshold)
    pub is_compliant: bool,
    /// Operational effectiveness period (Type II requires period of time)
    pub evaluation_period_days: u32,
    /// Verification timestamp
    pub timestamp: String,
}

/// GDPR verification result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GDPRResult {
    /// Overall compliance score (0-100)
    pub compliance_score: f64,
    /// Principles satisfied
    pub satisfied_principles: Vec<GDPRPrinciple>,
    /// Violations by principle
    pub violations: HashMap<GDPRPrinciple, Vec<ComplianceViolation>>,
    /// Is compliant (score >= threshold)
    pub is_compliant: bool,
    /// Data processing activities identified
    pub data_processing_activities: Vec<String>,
    /// Verification timestamp
    pub timestamp: String,
}

/// Third-party attestation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThirdPartyAttestation {
    /// Attestation ID
    pub attestation_id: String,
    /// Attesting organization
    pub attesting_organization: String,
    /// Auditor name
    pub auditor_name: String,
    /// Attestation date
    pub attestation_date: String,
    /// Framework attested (ISO 27001, SOC 2, GDPR, etc.)
    pub framework: String,
    /// Attestation statement
    pub statement: String,
    /// The auditor's signature in legalis-crypto's text form (empty when
    /// unsigned); see [`attestation`] for what it covers and
    /// [`ThirdPartyAttestation::verify_at`] for checking it.
    pub signature: String,
    /// Validity period in days
    pub validity_days: u32,
}

/// Main certification framework
#[derive(Debug, Clone)]
pub struct CertificationFramework {
    config: CertificationConfig,
}

impl CertificationFramework {
    /// Create new certification framework with config
    pub fn new(config: CertificationConfig) -> Self {
        Self { config }
    }

    /// ISO 27001 as far as the statutes state it: the outcome of
    /// [`Self::assess_iso27001`] in the 0.1.x shape.
    ///
    /// A control that was not checked is not in `satisfied_controls`; it has
    /// one entry of severity 0 in `violations` whose description starts with
    /// "not checked: ". `is_compliant` is true only when every
    /// control is satisfied.
    pub fn verify_iso27001(&self, statutes: &[Statute]) -> ISO27001Result {
        let summary = self.summarise(self.assess_iso27001(statutes));
        ISO27001Result {
            compliance_score: summary.score,
            satisfied_controls: summary.satisfied,
            violations: summary.violations,
            is_compliant: summary.passed,
            timestamp: chrono::Utc::now().to_rfc3339(),
        }
    }

    /// SOC 2 as far as the statutes state it: the outcome of
    /// [`Self::assess_soc2`] in the shape described at
    /// [`Self::verify_iso27001`].
    ///
    /// A Type II report attests that controls *operated* over a period.
    /// Statutes show no operation, so `evaluation_period_days` is 0 and
    /// `is_compliant` is false here; use [`Self::verify_soc2_type2_over`]
    /// when the period of operation is known.
    pub fn verify_soc2_type2(&self, statutes: &[Statute]) -> SOC2Type2Result {
        self.verify_soc2_type2_over(statutes, 0)
    }

    /// As [`Self::verify_soc2_type2`], for controls that the caller states
    /// to have operated for `evaluation_period_days` days. The period is the
    /// caller's statement and is only recorded; with 0 days the result is
    /// not compliant.
    pub fn verify_soc2_type2_over(
        &self,
        statutes: &[Statute],
        evaluation_period_days: u32,
    ) -> SOC2Type2Result {
        let summary = self.summarise(self.assess_soc2(statutes));
        SOC2Type2Result {
            compliance_score: summary.score,
            satisfied_criteria: summary.satisfied,
            violations: summary.violations,
            is_compliant: summary.passed && evaluation_period_days > 0,
            evaluation_period_days,
            timestamp: chrono::Utc::now().to_rfc3339(),
        }
    }

    /// The principles of Article 5 GDPR as far as the statutes state them:
    /// the outcome of [`Self::assess_gdpr`] in the shape described at
    /// [`Self::verify_iso27001`].
    pub fn verify_gdpr(&self, statutes: &[Statute]) -> GDPRResult {
        let summary = self.summarise(self.assess_gdpr(statutes));
        GDPRResult {
            compliance_score: summary.score,
            satisfied_principles: summary.satisfied,
            violations: summary.violations,
            is_compliant: summary.passed,
            data_processing_activities: statutes
                .iter()
                .filter(|s| controls::about_personal_data(s))
                .map(|s| s.id.clone())
                .collect(),
            timestamp: chrono::Utc::now().to_rfc3339(),
        }
    }

    fn summarise<C: Clone + Eq + std::hash::Hash>(
        &self,
        assessments: Vec<ControlAssessment<C>>,
    ) -> Summary<C> {
        let (score, passed) = controls::score(&assessments);
        let mut satisfied = Vec::new();
        let mut violations = HashMap::new();
        for assessment in assessments {
            if assessment.is_satisfied() {
                satisfied.push(assessment.control);
            } else {
                let entries = assessment.legacy_violations();
                violations.insert(assessment.control, entries);
            }
        }
        Summary {
            score,
            satisfied,
            violations,
            passed,
        }
    }

    /// The 0.1.6 entry point of attestations. It has no auditor key, so the
    /// attestation it returns is **unsigned** (`signature` empty, proves
    /// nothing; 0.1.6 wrote `SIG-<auditor>-<unix time>` there) and its id is
    /// `ATT-<framework>-<unix time>`. The date is read from the system clock.
    #[deprecated(
        since = "0.1.7",
        note = "unsigned; use CertificationFramework::issue_attestation with the auditor's Signer and a Clock"
    )]
    pub fn generate_attestation(
        &self,
        framework: &str,
        organization: &str,
        auditor: &str,
        is_compliant: bool,
    ) -> ThirdPartyAttestation {
        let now = chrono::Utc::now();
        ThirdPartyAttestation {
            attestation_id: format!(
                "{}{}-{}",
                attestation::ATTESTATION_ID_PREFIX,
                attestation::framework_tag(framework),
                now.timestamp()
            ),
            attesting_organization: organization.to_string(),
            auditor_name: auditor.to_string(),
            attestation_date: now.to_rfc3339(),
            framework: framework.to_string(),
            statement: attestation::statement_text(
                framework,
                organization,
                is_compliant,
                &now.format("%Y-%m-%d").to_string(),
            ),
            signature: String::new(),
            validity_days: attestation::ATTESTATION_VALIDITY_DAYS,
        }
    }
}

/// Assessments in the parts of the 0.1.x result types.
struct Summary<C> {
    score: f64,
    satisfied: Vec<C>,
    violations: HashMap<C, Vec<ComplianceViolation>>,
    passed: bool,
}

/// Generate comprehensive certification report
pub fn certification_report(
    iso_result: &Option<ISO27001Result>,
    soc2_result: &Option<SOC2Type2Result>,
    gdpr_result: &Option<GDPRResult>,
    attestations: &[ThirdPartyAttestation],
) -> String {
    let mut report = String::new();
    report.push_str("# Regulatory Certification Report\n\n");
    report.push_str(&format!(
        "Generated: {}\n\n",
        chrono::Utc::now().to_rfc3339()
    ));
    report.push_str("---\n\n");

    // ISO 27001 Section
    if let Some(iso) = iso_result {
        report.push_str("## ISO 27001:2013 Compliance\n\n");
        report.push_str(&format!(
            "**Compliance Score:** {:.1}%\n",
            iso.compliance_score
        ));
        report.push_str(&format!(
            "**Status:** {}\n",
            if iso.is_compliant {
                "✓ COMPLIANT"
            } else {
                "✗ NON-COMPLIANT"
            }
        ));
        report.push_str(&format!(
            "**Satisfied Controls:** {}\n",
            iso.satisfied_controls.len()
        ));
        report.push_str(&format!(
            "**Controls with Violations:** {}\n\n",
            iso.violations.len()
        ));

        if !iso.violations.is_empty() {
            report.push_str("### Violations by Control\n\n");
            for (control, viols) in &iso.violations {
                report.push_str(&format!("#### {}\n\n", control));
                for v in viols {
                    report.push_str(&format!("- **Statute:** `{}`\n", v.statute_id));
                    report.push_str(&format!("  - **Issue:** {}\n", v.description));
                    report.push_str(&format!("  - **Severity:** {}/10\n", v.severity));
                    report.push_str(&format!("  - **Recommendation:** {}\n", v.recommendation));
                }
                report.push('\n');
            }
        }
    }

    // SOC 2 Section
    if let Some(soc2) = soc2_result {
        report.push_str("## SOC 2 Type II Compliance\n\n");
        report.push_str(&format!(
            "**Compliance Score:** {:.1}%\n",
            soc2.compliance_score
        ));
        report.push_str(&format!(
            "**Status:** {}\n",
            if soc2.is_compliant {
                "✓ COMPLIANT"
            } else {
                "✗ NON-COMPLIANT"
            }
        ));
        if soc2.evaluation_period_days == 0 {
            report.push_str(
                "**Evaluation Period:** none (no operation of the controls was observed)\n",
            );
        } else {
            report.push_str(&format!(
                "**Evaluation Period:** {} days (as stated by the caller)\n",
                soc2.evaluation_period_days
            ));
        }
        report.push_str(&format!(
            "**Satisfied Criteria:** {}\n",
            soc2.satisfied_criteria.len()
        ));
        report.push_str(&format!(
            "**Criteria with Violations:** {}\n\n",
            soc2.violations.len()
        ));

        if !soc2.violations.is_empty() {
            report.push_str("### Violations by Criteria\n\n");
            for (criterion, viols) in &soc2.violations {
                report.push_str(&format!("#### {}\n\n", criterion));
                for v in viols {
                    report.push_str(&format!("- **Statute:** `{}`\n", v.statute_id));
                    report.push_str(&format!("  - **Issue:** {}\n", v.description));
                    report.push_str(&format!("  - **Severity:** {}/10\n", v.severity));
                    report.push_str(&format!("  - **Recommendation:** {}\n", v.recommendation));
                }
                report.push('\n');
            }
        }
    }

    // GDPR Section
    if let Some(gdpr) = gdpr_result {
        report.push_str("## GDPR Compliance\n\n");
        report.push_str(&format!(
            "**Compliance Score:** {:.1}%\n",
            gdpr.compliance_score
        ));
        report.push_str(&format!(
            "**Status:** {}\n",
            if gdpr.is_compliant {
                "✓ COMPLIANT"
            } else {
                "✗ NON-COMPLIANT"
            }
        ));
        report.push_str(&format!(
            "**Data Processing Activities:** {}\n",
            gdpr.data_processing_activities.len()
        ));
        report.push_str(&format!(
            "**Satisfied Principles:** {}\n",
            gdpr.satisfied_principles.len()
        ));
        report.push_str(&format!(
            "**Principles with Violations:** {}\n\n",
            gdpr.violations.len()
        ));

        if !gdpr.violations.is_empty() {
            report.push_str("### Violations by Principle\n\n");
            for (principle, viols) in &gdpr.violations {
                report.push_str(&format!("#### {}\n\n", principle));
                for v in viols {
                    report.push_str(&format!("- **Statute:** `{}`\n", v.statute_id));
                    report.push_str(&format!("  - **Issue:** {}\n", v.description));
                    report.push_str(&format!("  - **Severity:** {}/10\n", v.severity));
                    report.push_str(&format!("  - **Recommendation:** {}\n", v.recommendation));
                }
                report.push('\n');
            }
        }
    }

    // Attestations Section
    if !attestations.is_empty() {
        report.push_str("## Third-Party Attestations\n\n");
        for att in attestations {
            report.push_str(&format!("### {}\n\n", att.attestation_id));
            report.push_str(&format!("- **Framework:** {}\n", att.framework));
            report.push_str(&format!("- **Auditor:** {}\n", att.auditor_name));
            report.push_str(&format!(
                "- **Organization:** {}\n",
                att.attesting_organization
            ));
            report.push_str(&format!("- **Date:** {}\n", att.attestation_date));
            report.push_str(&format!("- **Validity:** {} days\n", att.validity_days));
            report.push_str(&format!("- **Statement:** {}\n", att.statement));
            if att.is_signed() {
                report.push_str(&format!(
                    "- **Signature:** `{}` (not verified by this report; see ThirdPartyAttestation::verify_at)\n\n",
                    att.signature
                ));
            } else {
                report.push_str("- **Signature:** none (unsigned: not evidence)\n\n");
            }
        }
    }

    report.push_str("---\n\n");
    report.push_str("*This report is generated by the Legalis Certification Framework*\n");

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType, TemporalValidity};

    fn create_test_statute(id: &str, title: &str, description: &str) -> Statute {
        Statute {
            id: id.to_string(),
            title: title.to_string(),
            effect: Effect {
                effect_type: EffectType::Grant,
                description: description.to_string(),
                parameters: Default::default(),
            },
            preconditions: vec![],
            jurisdiction: Some("Test Jurisdiction".to_string()),
            discretion_logic: Some("Test discretion logic".to_string()),
            temporal_validity: TemporalValidity::default(),
            version: 1,
            derives_from: vec![],
            applies_to: vec![],
            exceptions: vec![],
        }
    }

    #[test]
    fn test_certification_config_default() {
        let config = CertificationConfig::default();
        assert!(config.enable_iso27001);
        assert!(config.enable_soc2);
        assert!(config.enable_gdpr);
        assert_eq!(config.strictness_level, 0.8);
    }

    #[test]
    fn test_iso27001_control_display() {
        let control = ISO27001Control::AccessControl;
        assert_eq!(format!("{}", control), "A.9 Access Control");
    }

    #[test]
    fn test_soc2_criteria_display() {
        let criteria = SOC2Criteria::Security;
        assert_eq!(format!("{}", criteria), "Security");
    }

    #[test]
    fn test_gdpr_principle_display() {
        let principle = GDPRPrinciple::DataMinimization;
        assert_eq!(format!("{}", principle), "Data Minimization");
    }

    #[test]
    fn test_iso27001_verification_compliant() {
        let config = CertificationConfig::default();
        let framework = CertificationFramework::new(config);
        let statutes = vec![create_test_statute(
            "S1",
            "Test Statute",
            "A simple test statute",
        )];

        let result = framework.verify_iso27001(&statutes);
        assert!(result.compliance_score >= 0.0 && result.compliance_score <= 100.0);
        assert!(!result.satisfied_controls.is_empty() || !result.violations.is_empty());
    }

    #[test]
    fn test_iso27001_access_control_violation() {
        let config = CertificationConfig::default();
        let framework = CertificationFramework::new(config);
        let mut statute =
            create_test_statute("S1", "Access Control Policy", "Governs system access");
        statute.preconditions = vec![]; // No access controls

        let result = framework.verify_iso27001(&[statute]);

        assert_eq!(
            result.violations[&ISO27001Control::AccessControl][0].severity,
            7
        );
    }

    #[test]
    fn test_soc2_verification() {
        let config = CertificationConfig::default();
        let framework = CertificationFramework::new(config);
        let statutes = vec![create_test_statute(
            "S1",
            "Security Policy",
            "Defines security controls",
        )];

        let result = framework.verify_soc2_type2(&statutes);
        assert!(result.compliance_score >= 0.0 && result.compliance_score <= 100.0);
        assert_eq!(result.evaluation_period_days, 0);
        // The words "security" and "controls" state no control.
        assert!(result.violations.contains_key(&SOC2Criteria::Security));
    }

    #[test]
    fn test_gdpr_verification() {
        let config = CertificationConfig::default();
        let framework = CertificationFramework::new(config);
        let statutes = vec![create_test_statute(
            "S1",
            "Data Protection",
            "Protects personal data",
        )];

        let result = framework.verify_gdpr(&statutes);
        assert!(result.compliance_score >= 0.0 && result.compliance_score <= 100.0);
    }

    #[test]
    fn test_gdpr_personal_data_detection() {
        let config = CertificationConfig::default();
        let framework = CertificationFramework::new(config);
        let statute = create_test_statute(
            "S1",
            "Personal Data Collection",
            "Collects personal information",
        );

        let result = framework.verify_gdpr(&[statute]);
        assert_eq!(result.data_processing_activities.len(), 1);
        assert_eq!(result.data_processing_activities[0], "S1");
    }

    fn test_clock() -> legalis_core::clock::FixedClock {
        // 2026-06-01T00:00:00Z
        legalis_core::clock::FixedClock::new(
            chrono::DateTime::from_timestamp(1_780_272_000, 0).unwrap_or_default(),
        )
    }

    #[test]
    fn test_generate_attestation_compliant() -> Result<(), crate::error::VerifierError> {
        let config = CertificationConfig::default();
        let framework = CertificationFramework::new(config);
        let key = legalis_crypto::sign::SigningKey::generate(Default::default())?;

        let attestation = framework.issue_attestation(
            "ISO 27001",
            "Test Organization",
            "Test Auditor",
            true,
            &key,
            &test_clock(),
        )?;

        assert!(attestation.attestation_id.starts_with("ATT-ISO-27001-"));
        assert_eq!(attestation.framework, "ISO 27001");
        assert_eq!(attestation.attesting_organization, "Test Organization");
        assert_eq!(attestation.auditor_name, "Test Auditor");
        assert!(
            attestation
                .statement
                .contains("meets all required controls")
        );
        assert_eq!(attestation.validity_days, 365);
        assert!(attestation.is_signed());
        Ok(())
    }

    #[test]
    fn test_generate_attestation_non_compliant() -> Result<(), crate::error::VerifierError> {
        let config = CertificationConfig::default();
        let framework = CertificationFramework::new(config);
        let key = legalis_crypto::sign::SigningKey::generate(Default::default())?;

        let attestation = framework.issue_attestation(
            "SOC 2",
            "Test Org",
            "Auditor Name",
            false,
            &key,
            &test_clock(),
        )?;

        assert!(attestation.statement.contains("Non-compliance issues"));
        Ok(())
    }

    /// The 0.1.6 entry point has no key: its attestation is unsigned and
    /// never verifies (0.1.6 wrote "SIG-<auditor>-<time>" as a signature).
    #[test]
    #[allow(deprecated)]
    fn legacy_attestation_is_unsigned_and_never_verifies() -> Result<(), crate::error::VerifierError>
    {
        let framework = CertificationFramework::new(CertificationConfig::default());
        let attestation = framework.generate_attestation("SOC 2", "Org", "Auditor", true);
        assert!(!attestation.is_signed());
        assert!(attestation.signature.is_empty());
        let key = legalis_crypto::sign::SigningKey::generate(Default::default())?;
        assert!(
            attestation
                .verify_with_key(
                    key.public_key(),
                    chrono::DateTime::from_timestamp(1_780_272_000, 0).unwrap_or_default(),
                )
                .is_err()
        );
        let report = certification_report(&None, &None, &None, &[attestation]);
        assert!(report.contains("none (unsigned: not evidence)"));
        Ok(())
    }

    #[test]
    fn test_certification_report_generation() -> Result<(), crate::error::VerifierError> {
        let config = CertificationConfig::default();
        let framework = CertificationFramework::new(config);
        let statutes = vec![create_test_statute("S1", "Test", "Test statute")];

        let iso_result = framework.verify_iso27001(&statutes);
        let soc2_result = framework.verify_soc2_type2(&statutes);
        let gdpr_result = framework.verify_gdpr(&statutes);

        let key = legalis_crypto::sign::SigningKey::generate(Default::default())?;
        let attestation = framework.issue_attestation(
            "ISO 27001",
            "Test Org",
            "Auditor",
            true,
            &key,
            &test_clock(),
        )?;

        let report = certification_report(
            &Some(iso_result),
            &Some(soc2_result),
            &Some(gdpr_result),
            &[attestation],
        );

        assert!(report.contains("# Regulatory Certification Report"));
        assert!(report.contains("ISO 27001:2013 Compliance"));
        assert!(report.contains("SOC 2 Type II Compliance"));
        assert!(report.contains("GDPR Compliance"));
        assert!(report.contains("Third-Party Attestations"));
        assert!(report.contains("not verified by this report"));
        Ok(())
    }

    /// 0.1.6 answered "no standard specified" for every statute, so every
    /// encryption statute was a violation whatever it said.
    #[test]
    fn named_cipher_satisfies_the_cryptography_control() {
        let framework = CertificationFramework::new(CertificationConfig::default());
        let named = create_test_statute(
            "S1",
            "Data encryption",
            "Records are encrypted with AES-256-GCM",
        );
        let result = framework.verify_iso27001(&[named]);
        assert!(
            result
                .satisfied_controls
                .contains(&ISO27001Control::Cryptography),
            "{:?}",
            result.violations
        );

        let vague = create_test_statute("S2", "Data encryption", "Records are encrypted");
        let weak = create_test_statute("S3", "Data encryption", "Records are encrypted with DES");
        let result = framework.verify_iso27001(&[vague, weak]);
        let violations = result
            .violations
            .get(&ISO27001Control::Cryptography)
            .cloned()
            .unwrap_or_default();
        assert_eq!(violations.len(), 2, "{violations:?}");
        assert!(violations[1].description.contains("des"), "{violations:?}");
    }

    #[test]
    fn stated_uptime_satisfies_the_availability_criterion() {
        let framework = CertificationFramework::new(CertificationConfig::default());
        let measured = create_test_statute(
            "S1",
            "Service availability",
            "The registry shall have 99.9% uptime per month",
        );
        let result = framework.verify_soc2_type2(&[measured]);
        assert!(
            result
                .satisfied_criteria
                .contains(&SOC2Criteria::Availability),
            "{:?}",
            result.violations
        );
        let vague = create_test_statute(
            "S2",
            "Service availability",
            "The registry shall offer redundancy",
        );
        let result = framework.verify_soc2_type2(&[vague]);
        assert!(result.violations.contains_key(&SOC2Criteria::Availability));
    }

    #[test]
    fn test_compliance_violation_structure() {
        let violation = ComplianceViolation {
            statute_id: "S1".to_string(),
            description: "Test violation".to_string(),
            severity: 7,
            recommendation: "Fix it".to_string(),
            references: vec!["REF-1".to_string()],
        };

        assert_eq!(violation.statute_id, "S1");
        assert_eq!(violation.severity, 7);
        assert_eq!(violation.references.len(), 1);
    }
}

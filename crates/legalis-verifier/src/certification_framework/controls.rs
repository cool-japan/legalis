//! How each control, criterion and principle is decided.
//!
//! A statute set is assessed control by control. Every control ends in one
//! of three states ([`ControlStatus`]): satisfied on a stated basis,
//! violated by named statutes, or **not checked**. Not checked is the
//! default: a control is never satisfied because nothing was found.
//!
//! # Evidence
//!
//! Which statutes a control concerns is read from whole words of the title,
//! effect description, discretion logic and effect parameters. Whether such
//! a statute fulfils the control is decided from *structured* statements
//! only:
//!
//! * a named **effect parameter** with a value (not empty, `none`, `no`,
//!   `false`, `0`, `n/a`, `unknown` or `tbd`); names are compared in lower
//!   case with `-` and spaces as `_`;
//! * an attribute that the preconditions **require**: a `HasAttribute` or
//!   `AttributeEquals` (with a value as above) that is a precondition or a
//!   part of one joined by `And`, matched by the words of its key;
//! * for cryptography and availability, the names and figures described in
//!   the crate's lexicon (algorithm names that are not prohibited, uptime
//!   percentages, recovery objectives).
//!
//! | Control | Concerns statutes about | Fulfilled by |
//! |---|---|---|
//! | ISO A.9 | access | required role, permission, authentication, authorisation or clearance; parameter `access_control`, `authentication`, `authorization` |
//! | ISO A.10 | encryption | a named acceptable standard |
//! | ISO A.18 | every statute | a stated jurisdiction (the only part of A.18 that is checked) |
//! | SOC 2 Security, Confidentiality | security; confidentiality | as A.9, or a named acceptable standard |
//! | SOC 2 Availability | availability | a measurable requirement |
//! | SOC 2 Processing Integrity | processing integrity | parameter `input_validation`, `reconciliation`, `integrity_check` |
//! | SOC 2 Privacy | personal data | lawful basis, retention period and security measures as below |
//! | GDPR lawfulness | personal data | parameter `legal_basis` naming a basis of Art. 6(1); required consent attribute |
//! | GDPR purpose limitation | personal data | parameter `purpose` without catch-all words |
//! | GDPR data minimisation | personal data | parameters `data_categories` and `necessary_data_categories` (comma-separated), the first within the second |
//! | GDPR accuracy | personal data | parameter `rectification_period` or `accuracy_review_period` with a duration |
//! | GDPR storage limitation | personal data | parameter `retention_period` with a duration |
//! | GDPR integrity and confidentiality | personal data | as SOC 2 Security |
//! | GDPR accountability | personal data | parameter `audit_log`, `data_protection_officer`, `impact_assessment`, `records_of_processing` |
//!
//! A statement counts only when the statute can apply; attribute keys with a
//! word such as "withdrawn" or "denied" state nothing.
//!
//! A concerned statute without such a statement violates the control; when
//! its words suggest that the matter is regulated in prose, or the control
//! asks for something prose may state (purpose, minimisation, accuracy), it
//! is not checked instead.
//!
//! # Declared controls
//!
//! The remaining ISO domains (A.5 to A.8 and A.11 to A.17) cannot be read
//! from a statute. They, and every other control without a violation, can be
//! declared: by `CertificationConfig::custom_controls`, which maps a control
//! id ([`ISO27001Control::control_id`] and its counterparts) to the ids of
//! the statutes that implement it, or by the effect parameter `controls`
//! with a comma-separated list of control ids. The declaration itself is
//! taken on trust; checked is that every named statute exists and can apply.
//!
//! Compliance needs every control of the framework to be satisfied.

use std::collections::BTreeSet;

use legalis_core::{Condition, Statute};
use serde::{Deserialize, Serialize};

use super::{
    CertificationFramework, ComplianceViolation, GDPRPrinciple, ISO27001Control, SOC2Criteria,
    lexicon,
};
use crate::checks::NOT_CHECKED_PREFIX;
use crate::checks::logic::{Decision, can_apply};

/// The effect parameter listing the control ids a statute implements.
pub const CONTROLS_PARAMETER: &str = "controls";

/// The state of one control.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ControlStatus {
    /// Fulfilled, on the stated basis.
    Satisfied {
        /// What the statutes state.
        basis: String,
    },
    /// Violated: see [`ControlAssessment::violations`].
    Violated,
    /// Neither: nothing was established.
    NotChecked {
        /// Why not.
        reason: String,
    },
}

/// The assessment of one control.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ControlAssessment<C> {
    /// The control.
    pub control: C,
    /// Its state.
    pub status: ControlStatus,
    /// The violations; empty unless the state is
    /// [`ControlStatus::Violated`].
    pub violations: Vec<ComplianceViolation>,
}

impl<C> ControlAssessment<C> {
    /// Whether the control is satisfied.
    #[must_use]
    pub fn is_satisfied(&self) -> bool {
        matches!(self.status, ControlStatus::Satisfied { .. })
    }

    /// Whether nothing was established about the control.
    #[must_use]
    pub fn is_not_checked(&self) -> bool {
        matches!(self.status, ControlStatus::NotChecked { .. })
    }

    /// The entries for the violation map of the 0.1.x result types: the
    /// violations, or one entry of severity 0 that starts with
    /// "not checked: ".
    pub(super) fn legacy_violations(&self) -> Vec<ComplianceViolation> {
        match &self.status {
            ControlStatus::Satisfied { .. } => Vec::new(),
            ControlStatus::Violated => self.violations.clone(),
            ControlStatus::NotChecked { reason } => vec![ComplianceViolation {
                statute_id: "(statute set)".to_string(),
                description: format!("{NOT_CHECKED_PREFIX}{reason}"),
                severity: 0,
                recommendation:
                    "State the control in structured form or declare the implementing statutes in custom_controls"
                        .to_string(),
                references: Vec::new(),
            }],
        }
    }
}

/// The score of a set of assessments (0-100) and whether every control is
/// satisfied: every control has the same weight; a satisfied control counts fully, a
/// violated one loses 10 points for each violation, an unchecked one counts
/// nothing.
pub(super) fn score<C>(assessments: &[ControlAssessment<C>]) -> (f64, bool) {
    let weight = 100.0 / assessments.len().max(1) as f64;
    let total: f64 = assessments
        .iter()
        .map(|a| match a.status {
            ControlStatus::Satisfied { .. } => weight,
            ControlStatus::Violated => (weight - 10.0 * a.violations.len() as f64).max(0.0),
            ControlStatus::NotChecked { .. } => 0.0,
        })
        .sum();
    let satisfied =
        !assessments.is_empty() && assessments.iter().all(ControlAssessment::is_satisfied);
    // Summing the weights may end just above or below 100.
    let total = if satisfied { 100.0 } else { total.min(100.0) };
    (total, satisfied)
}

impl ISO27001Control {
    /// The id used in declarations, e.g. `ISO27001:A.9`.
    #[must_use]
    pub fn control_id(&self) -> String {
        let name = self.to_string();
        format!("ISO27001:{}", name.split(' ').next().unwrap_or(&name))
    }
}

impl SOC2Criteria {
    /// The id used in declarations, e.g. `SOC2:Processing Integrity`.
    #[must_use]
    pub fn control_id(&self) -> String {
        format!("SOC2:{self}")
    }
}

impl GDPRPrinciple {
    /// The id used in declarations, e.g. `GDPR:Accuracy`.
    #[must_use]
    pub fn control_id(&self) -> String {
        format!("GDPR:{self}")
    }
}

/// What was found about one statute that a control concerns.
enum Finding {
    /// Fulfilled if the statute can apply.
    Fulfilled(String),
    /// Fulfilled whether or not the statute can apply.
    Stated(String),
    Violated {
        description: String,
        severity: u8,
        recommendation: &'static str,
    },
    NotChecked(String),
}

use Finding::{Fulfilled, NotChecked};

fn violated(description: impl Into<String>, severity: u8, recommendation: &'static str) -> Finding {
    Finding::Violated {
        description: description.into(),
        severity,
        recommendation,
    }
}

// --- what a statute says --------------------------------------------------

/// Whether a word of the statute's texts satisfies `matches`.
fn mentions(statute: &Statute, matches: impl Fn(&str) -> bool) -> bool {
    lexicon::sources(statute)
        .iter()
        .any(|text| lexicon::tokens(text).iter().any(|w| matches(w)))
}

fn starts_with_any(word: &str, stems: &[&str]) -> bool {
    stems.iter().any(|s| word.starts_with(s))
}

fn about_access(s: &Statute) -> bool {
    mentions(s, |w| w.starts_with("access"))
}

fn about_encryption(s: &Statute) -> bool {
    mentions(s, |w| starts_with_any(w, &["encrypt", "crypto"]))
}

fn about_security(s: &Statute) -> bool {
    mentions(s, |w| matches!(w, "security" | "cybersecurity"))
}

fn about_confidentiality(s: &Statute) -> bool {
    mentions(s, |w| w.starts_with("confidential"))
}

fn about_availability(s: &Statute) -> bool {
    mentions(s, |w| {
        starts_with_any(w, &["availab", "uptime", "redundan"])
    })
}

fn about_processing_integrity(s: &Statute) -> bool {
    mentions(s, |w| w == "processing") && mentions(s, |w| w == "integrity")
}

/// Whether a statute concerns personal data; any word starting with "data"
/// counts.
pub(super) fn about_personal_data(s: &Statute) -> bool {
    mentions(s, |w| {
        matches!(w, "personal" | "privacy" | "pii") || w.starts_with("data")
    })
}

fn has_content(value: &str) -> bool {
    !matches!(
        value.trim().to_lowercase().as_str(),
        "" | "none" | "no" | "false" | "0" | "n/a" | "unknown" | "tbd"
    )
}

/// The value of the first effect parameter with one of `names`.
fn parameter<'a>(statute: &'a Statute, names: &[&str]) -> Option<(&'a str, &'a str)> {
    let mut found: Vec<(&str, &str)> = statute
        .effect
        .parameters
        .iter()
        .filter(|(key, value)| {
            let key = key.trim().to_lowercase().replace(['-', ' '], "_");
            names.contains(&key.as_str()) && has_content(value)
        })
        .map(|(key, value)| (key.as_str(), value.trim()))
        .collect();
    found.sort_unstable();
    found.first().copied()
}

/// The words of an attribute key: `userRole` and `user_role` are both
/// `user`, `role`.
fn key_words(key: &str) -> Vec<String> {
    let mut spaced = String::new();
    let mut lower = false;
    for c in key.chars() {
        if c.is_uppercase() && lower {
            spaced.push(' ');
        }
        lower = c.is_lowercase() || c.is_numeric();
        spaced.push(c);
    }
    lexicon::tokens(&spaced)
}

/// The first attribute the preconditions require whose key contains one of
/// `words` (a key with a word such as `withdrawn` or `denied` states the opposite)
fn required_attribute<'a>(statute: &'a Statute, words: &[&str]) -> Option<&'a str> {
    let mut stack: Vec<&Condition> = statute.preconditions.iter().rev().collect();
    while let Some(condition) = stack.pop() {
        let key = match condition {
            Condition::And(left, right) => {
                stack.push(right);
                stack.push(left);
                continue;
            }
            Condition::HasAttribute { key } => key,
            Condition::AttributeEquals { key, value } if has_content(value) => key,
            _ => continue,
        };
        let key_words = key_words(key);
        if key_words.iter().any(|w| DENYING.contains(&w.as_str())) {
            continue;
        }
        if key_words.iter().any(|w| words.contains(&w.as_str())) {
            return Some(key);
        }
    }
    None
}

/// Words that turn the meaning of an attribute key around.
const DENYING: [&str; 25] = [
    "no",
    "not",
    "non",
    "without",
    "missing",
    "lacks",
    "lacking",
    "absent",
    "withdrawn",
    "denied",
    "refused",
    "revoked",
    "rejected",
    "failed",
    "expired",
    "invalid",
    "disabled",
    "suspended",
    "removed",
    "unauthorized",
    "unauthorised",
    "unauthenticated",
    "declined",
    "pending",
    "never",
];

/// The access control a statute states.
fn access_control(s: &Statute) -> Option<String> {
    const WORDS: [&str; 14] = [
        "role",
        "roles",
        "permission",
        "permissions",
        "authenticated",
        "authentication",
        "authorized",
        "authorised",
        "authorization",
        "authorisation",
        "clearance",
        "credential",
        "credentials",
        "mfa",
    ];
    if let Some(key) = required_attribute(s, &WORDS) {
        return Some(format!("{} requires the attribute {key:?}", s.id));
    }
    parameter(
        s,
        &[
            "access_control",
            "authentication",
            "authorization",
            "authorisation",
        ],
    )
    .map(|(key, value)| format!("{} states {key} = {value:?}", s.id))
}

/// The security measure a statute states: access control or a named
/// cryptographic standard.
fn security_measure(s: &Statute) -> Option<String> {
    access_control(s).or_else(|| {
        lexicon::specifies_crypto_standards(s)
            .then(|| format!("{} names an acceptable cryptographic standard", s.id))
    })
}

/// Whether a text states a positive period of time.
fn is_duration(text: &str) -> bool {
    const UNITS: [&str; 10] = [
        "hour", "hours", "day", "days", "week", "weeks", "month", "months", "year", "years",
    ];
    let words = lexicon::tokens(text);
    words.windows(2).any(|pair| {
        lexicon::number(&pair[0]).is_some_and(|n| n > 0.0) && UNITS.contains(&pair[1].as_str())
    })
}

// --- the controls ---------------------------------------------------------

/// Prose that mentions the matter cannot be judged; silence violates.
fn missing(
    s: &Statute,
    stems: &[&str],
    description: &str,
    severity: u8,
    recommendation: &'static str,
) -> Finding {
    if mentions(s, |w| starts_with_any(w, stems)) {
        NotChecked(format!(
            "{} mentions the matter in prose only, which is not interpreted ({description})",
            s.id
        ))
    } else {
        violated(description, severity, recommendation)
    }
}

fn lawful_basis(s: &Statute) -> Finding {
    const BASES: [&str; 9] = [
        "consent",
        "contract",
        "legal obligation",
        "vital interest",
        "vital interests",
        "public interest",
        "public task",
        "legitimate interest",
        "legitimate interests",
    ];
    const FIX: &str = "Specify legal basis (consent, contract, legal obligation, etc.)";
    if let Some((key, value)) = parameter(s, &["legal_basis", "lawful_basis"]) {
        let words = lexicon::tokens(value).join(" ");
        return if BASES.contains(&words.as_str()) {
            Fulfilled(format!("{} states {key} = {value:?}", s.id))
        } else {
            violated(
                format!("{value:?} is not a legal basis of Article 6(1)"),
                9,
                FIX,
            )
        };
    }
    if let Some(key) = required_attribute(s, &["consent", "consented"]) {
        return Fulfilled(format!("{} requires the attribute {key:?}", s.id));
    }
    missing(
        s,
        &["consent", "contract", "legitimate", "lawful"],
        "Personal data processing without specified legal basis",
        9,
        FIX,
    )
}

fn retention(s: &Statute) -> Finding {
    const FIX: &str = "Specify retention period and deletion procedures";
    if let Some((key, value)) = parameter(s, &["retention_period", "retention"]) {
        return if is_duration(value) {
            Fulfilled(format!("{} states {key} = {value:?}", s.id))
        } else {
            violated(format!("{value:?} is not a retention period"), 7, FIX)
        };
    }
    missing(
        s,
        &["retention", "retain", "delet", "eras", "period"],
        "No data retention period or deletion policy specified",
        7,
        FIX,
    )
}

fn personal_data_security(s: &Statute) -> Finding {
    match security_measure(s) {
        Some(basis) => Fulfilled(basis),
        None => missing(
            s,
            &["encrypt", "secur", "protect", "safeguard", "confidential"],
            "Personal data processing without security measures",
            9,
            "Implement encryption, access controls, and security monitoring",
        ),
    }
}

fn iso_finding(control: &ISO27001Control, s: &Statute) -> Option<Finding> {
    match control {
        ISO27001Control::AccessControl => about_access(s).then(|| match access_control(s) {
            Some(basis) => Fulfilled(basis),
            None => violated(
                "Statute mentions access but lacks explicit access control mechanisms",
                7,
                "Add access control preconditions (e.g., role-based, attribute-based)",
            ),
        }),
        ISO27001Control::Cryptography => about_encryption(s).then(|| {
            if lexicon::specifies_crypto_standards(s) {
                return Fulfilled(format!(
                    "{} names an acceptable cryptographic standard",
                    s.id
                ));
            }
            let weak = lexicon::weak_crypto_names(s);
            violated(
                if weak.is_empty() {
                    "Encryption mentioned but cryptographic standards not specified".to_string()
                } else {
                    format!(
                        "Encryption mentioned but only deprecated algorithms are named ({})",
                        weak.join(", ")
                    )
                },
                8,
                "Specify cryptographic algorithms and key management procedures",
            )
        }),
        ISO27001Control::Compliance => Some(
            match s.jurisdiction.as_deref().filter(|j| !j.trim().is_empty()) {
                Some(j) => Finding::Stated(format!("{} states the jurisdiction {j:?}", s.id)),
                None => violated(
                    "Missing jurisdiction specification required for compliance verification",
                    6,
                    "Specify jurisdiction to ensure legal compliance",
                ),
            },
        ),
        _ => None,
    }
}

fn soc2_finding(criterion: &SOC2Criteria, s: &Statute) -> Option<Finding> {
    let guarded = |what: &str| match security_measure(s) {
        Some(basis) => Fulfilled(basis),
        None => violated(
            format!("{what} statute lacks explicit security controls"),
            8,
            "Add authentication, authorization, or encryption requirements",
        ),
    };
    match criterion {
        SOC2Criteria::Security => about_security(s).then(|| guarded("Security-related")),
        SOC2Criteria::Confidentiality => {
            about_confidentiality(s).then(|| guarded("Confidentiality-related"))
        }
        SOC2Criteria::Availability => about_availability(s).then(|| {
            if lexicon::has_availability_requirements(s) {
                Fulfilled(format!("{} states a measurable requirement", s.id))
            } else {
                violated(
                    "Availability mentioned but no measurable requirement (uptime percentage, RTO or RPO)",
                    6,
                    "Specify availability SLAs and redundancy mechanisms",
                )
            }
        }),
        SOC2Criteria::ProcessingIntegrity => about_processing_integrity(s).then(|| {
            match parameter(s, &["input_validation", "reconciliation", "integrity_check"]) {
                Some((key, value)) => Fulfilled(format!("{} states {key} = {value:?}", s.id)),
                None => violated(
                    "Statute related to Processing Integrity states no integrity control",
                    5,
                    "Add an input_validation, reconciliation or integrity_check parameter",
                ),
            }
        }),
        SOC2Criteria::Privacy => about_personal_data(s).then(|| {
            // The worst of the three protections.
            let mut fulfilled = Vec::new();
            let mut unchecked = None;
            for finding in [lawful_basis(s), retention(s), personal_data_security(s)] {
                match finding {
                    Fulfilled(basis) | Finding::Stated(basis) => fulfilled.push(basis),
                    NotChecked(reason) => unchecked = unchecked.or(Some(reason)),
                    violation @ Finding::Violated { .. } => return violation,
                }
            }
            match unchecked {
                Some(reason) => NotChecked(reason),
                None => Fulfilled(fulfilled.join("; ")),
            }
        }),
    }
}

fn gdpr_finding(principle: &GDPRPrinciple, s: &Statute) -> Option<Finding> {
    if !about_personal_data(s) {
        return None;
    }
    let unstated = |what: &str| NotChecked(format!("{} has no parameter {what}", s.id));
    Some(match principle {
        GDPRPrinciple::LawfulnessFairnessTransparency => lawful_basis(s),
        GDPRPrinciple::PurposeLimitation => match parameter(s, &["purpose"]) {
            None => unstated("purpose"),
            Some((_, value)) => {
                const VAGUE: [&str; 9] = [
                    "various",
                    "general",
                    "any",
                    "all",
                    "other",
                    "etc",
                    "miscellaneous",
                    "future",
                    "unspecified",
                ];
                match lexicon::tokens(value)
                    .iter()
                    .find(|w| VAGUE.contains(&w.as_str()))
                {
                    Some(word) => violated(
                        format!("Data processing purpose is vague or overly broad ({word:?})"),
                        7,
                        "Clearly specify the specific, explicit, and legitimate purpose",
                    ),
                    None => Fulfilled(format!("{} states purpose = {value:?}", s.id)),
                }
            }
        },
        GDPRPrinciple::DataMinimization => {
            let list = |name: &str| {
                parameter(s, &[name]).map(|(_, value)| {
                    value
                        .split(',')
                        .map(|c| c.trim().to_lowercase())
                        .filter(|c| !c.is_empty())
                        .collect::<BTreeSet<String>>()
                })
            };
            match (list("data_categories"), list("necessary_data_categories")) {
                (Some(collected), Some(necessary)) => {
                    let excess: Vec<String> = collected.difference(&necessary).cloned().collect();
                    if excess.is_empty() {
                        Fulfilled(format!(
                            "{} collects only categories it states as necessary",
                            s.id
                        ))
                    } else {
                        violated(
                            format!(
                                "Data collection exceeds the stated need: {}",
                                excess.join(", ")
                            ),
                            6,
                            "Limit data collection to what is necessary and relevant",
                        )
                    }
                }
                _ => unstated("data_categories or necessary_data_categories"),
            }
        }
        GDPRPrinciple::Accuracy => {
            match parameter(s, &["rectification_period", "accuracy_review_period"]) {
                None => unstated("rectification_period or accuracy_review_period"),
                Some((key, value)) if is_duration(value) => {
                    Fulfilled(format!("{} states {key} = {value:?}", s.id))
                }
                Some((key, value)) => violated(
                    format!("{key} = {value:?} is not a period of time"),
                    6,
                    "State within which time inaccurate data are rectified",
                ),
            }
        }
        GDPRPrinciple::StorageLimitation => retention(s),
        GDPRPrinciple::IntegrityAndConfidentiality => personal_data_security(s),
        GDPRPrinciple::Accountability => match parameter(
            s,
            &[
                "audit_log",
                "data_protection_officer",
                "impact_assessment",
                "records_of_processing",
            ],
        ) {
            Some((key, value)) => Fulfilled(format!("{} states {key} = {value:?}", s.id)),
            None => missing(
                s,
                &["log", "audit", "monitor", "record", "officer"],
                "Lack of accountability measures (logging, auditing, DPO)",
                6,
                "Implement logging, auditing, and data protection impact assessments",
            ),
        },
    })
}

impl CertificationFramework {
    /// Assesses every ISO/IEC 27001 control domain (see the
    /// [module documentation](self)).
    #[must_use]
    pub fn assess_iso27001(&self, statutes: &[Statute]) -> Vec<ControlAssessment<ISO27001Control>> {
        use ISO27001Control::*;
        [
            InformationSecurityPolicies,
            OrganizationOfInformationSecurity,
            HumanResourceSecurity,
            AssetManagement,
            AccessControl,
            Cryptography,
            PhysicalAndEnvironmentalSecurity,
            OperationsSecurity,
            CommunicationsSecurity,
            SystemAcquisitionDevelopmentMaintenance,
            SupplierRelationships,
            InformationSecurityIncidentManagement,
            BusinessContinuityManagement,
            Compliance,
        ]
        .into_iter()
        .map(|control| {
            let reference = format!("ISO/IEC 27001:2013 {control}");
            let id = control.control_id();
            self.assess(control, &id, &reference, statutes, iso_finding)
        })
        .collect()
    }

    /// Assesses every SOC 2 trust services criterion as far as statutes
    /// state it: the design of the controls, not their operation (see the
    /// [module documentation](self)).
    #[must_use]
    pub fn assess_soc2(&self, statutes: &[Statute]) -> Vec<ControlAssessment<SOC2Criteria>> {
        [
            SOC2Criteria::Security,
            SOC2Criteria::Availability,
            SOC2Criteria::ProcessingIntegrity,
            SOC2Criteria::Confidentiality,
            SOC2Criteria::Privacy,
        ]
        .into_iter()
        .map(|criterion| {
            let reference = format!("SOC 2 - {criterion}");
            let id = criterion.control_id();
            self.assess(criterion, &id, &reference, statutes, soc2_finding)
        })
        .collect()
    }

    /// Assesses every principle of Article 5 GDPR (see the
    /// [module documentation](self)).
    #[must_use]
    pub fn assess_gdpr(&self, statutes: &[Statute]) -> Vec<ControlAssessment<GDPRPrinciple>> {
        [
            (
                GDPRPrinciple::LawfulnessFairnessTransparency,
                "GDPR Article 6",
            ),
            (GDPRPrinciple::PurposeLimitation, "GDPR Article 5(1)(b)"),
            (GDPRPrinciple::DataMinimization, "GDPR Article 5(1)(c)"),
            (GDPRPrinciple::Accuracy, "GDPR Article 5(1)(d)"),
            (GDPRPrinciple::StorageLimitation, "GDPR Article 5(1)(e)"),
            (
                GDPRPrinciple::IntegrityAndConfidentiality,
                "GDPR Article 5(1)(f), Article 32",
            ),
            (
                GDPRPrinciple::Accountability,
                "GDPR Article 5(2), Article 24",
            ),
        ]
        .into_iter()
        .map(|(principle, reference)| {
            let id = principle.control_id();
            self.assess(principle, &id, reference, statutes, gdpr_finding)
        })
        .collect()
    }

    fn assess<C>(
        &self,
        control: C,
        id: &str,
        reference: &str,
        statutes: &[Statute],
        finding: fn(&C, &Statute) -> Option<Finding>,
    ) -> ControlAssessment<C> {
        let mut violations = Vec::new();
        let mut bases = Vec::new();
        let mut unchecked = Vec::new();
        let mut violate = |statute_id: &str, description, severity, recommendation: &str| {
            violations.push(ComplianceViolation {
                statute_id: statute_id.to_string(),
                description,
                severity,
                recommendation: recommendation.to_string(),
                references: vec![reference.to_string()],
            });
        };
        for statute in statutes {
            match finding(&control, statute) {
                None => {}
                Some(Finding::Stated(basis)) => bases.push(basis),
                Some(Fulfilled(basis)) => match can_apply(statute) {
                    Decision::Yes { .. } => bases.push(basis),
                    Decision::No { .. } => {
                        unchecked.push(format!("{basis}, but the statute can never apply"));
                    }
                    Decision::Undecided { reason } => unchecked.push(format!(
                        "{basis}, but whether the statute can apply was not decided: {reason}"
                    )),
                },
                Some(NotChecked(reason)) => unchecked.push(reason),
                Some(Finding::Violated {
                    description,
                    severity,
                    recommendation,
                }) => violate(&statute.id, description, severity, recommendation),
            }
        }
        // Declarations replace what was not checked, not a violation.
        let mut declared = Vec::new();
        let mut undecided = Vec::new();
        for implementing in self.declared(id, statutes) {
            let candidates: Vec<&Statute> =
                statutes.iter().filter(|s| s.id == implementing).collect();
            if candidates.is_empty() {
                violate(
                    &implementing,
                    format!("{id} is mapped to statute {implementing:?}, which is not in the set"),
                    8,
                    "Map the control to a statute of the set",
                );
            }
            for statute in candidates {
                match can_apply(statute) {
                    Decision::Yes { .. } => {
                        declared.push(format!("declared to be implemented by {}", statute.id));
                    }
                    Decision::No { .. } => violate(
                        &statute.id,
                        format!("{id} is mapped to a statute that can never apply"),
                        8,
                        "Map the control to a statute that can apply",
                    ),
                    Decision::Undecided { reason } => undecided.push(format!(
                        "whether the declared statute {} can apply was not decided: {reason}",
                        statute.id
                    )),
                }
            }
        }
        let status = if !violations.is_empty() {
            ControlStatus::Violated
        } else if !undecided.is_empty() {
            ControlStatus::NotChecked {
                reason: undecided.join("; "),
            }
        } else if !declared.is_empty() {
            ControlStatus::Satisfied {
                basis: declared
                    .into_iter()
                    .chain(bases)
                    .collect::<Vec<_>>()
                    .join("; "),
            }
        } else if !unchecked.is_empty() {
            ControlStatus::NotChecked {
                reason: unchecked.join("; "),
            }
        } else if bases.is_empty() {
            ControlStatus::NotChecked {
                reason: format!("no statute of the set addresses {id} or declares it"),
            }
        } else {
            ControlStatus::Satisfied {
                basis: bases.join("; "),
            }
        };
        ControlAssessment {
            control,
            status,
            violations,
        }
    }

    /// The ids of the statutes declared to implement the control `id`.
    fn declared(&self, id: &str, statutes: &[Statute]) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = self
            .config
            .custom_controls
            .iter()
            .filter(|(key, _)| key.trim().eq_ignore_ascii_case(id))
            .flat_map(|(_, ids)| ids.iter().cloned())
            .collect();
        for statute in statutes {
            if parameter(statute, &[CONTROLS_PARAMETER])
                .is_some_and(|(_, list)| list.split(',').any(|c| c.trim().eq_ignore_ascii_case(id)))
            {
                out.insert(statute.id.clone());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::certification_framework::CertificationConfig;
    use legalis_core::{ComparisonOp, Effect, EffectType};

    fn statute(id: &str, what: &str) -> Statute {
        Statute::new(id, id, Effect::new(EffectType::Obligation, what)).with_jurisdiction("EU")
    }

    fn with(mut s: Statute, parameters: &[(&str, &str)]) -> Statute {
        for (key, value) in parameters {
            s.effect
                .parameters
                .insert((*key).to_string(), (*value).to_string());
        }
        s
    }

    fn attribute(key: &str) -> Condition {
        Condition::HasAttribute {
            key: key.to_string(),
        }
    }

    fn framework() -> CertificationFramework {
        CertificationFramework::new(CertificationConfig::default())
    }

    fn gdpr(s: &Statute, principle: GDPRPrinciple) -> ControlStatus {
        framework()
            .assess_gdpr(std::slice::from_ref(s))
            .into_iter()
            .find(|a| a.control == principle)
            .map(|a| a.status)
            .expect("every principle is assessed")
    }

    fn complete_gdpr_statute() -> Statute {
        with(
            statute("P", "Process personal data of patients"),
            &[
                ("legal_basis", "legal obligation"),
                ("purpose", "Billing of treatments"),
                ("data_categories", "name, insurance number"),
                (
                    "necessary_data_categories",
                    "Insurance number, name, address",
                ),
                ("rectification_period", "30 days"),
                ("retention_period", "10 years"),
                ("audit_log", "every access"),
                ("cipher", "AES-256"),
            ],
        )
    }

    #[test]
    fn a_fully_stated_statute_is_gdpr_compliant() {
        let s = complete_gdpr_statute();
        let r = framework().verify_gdpr(&[s]);
        assert!(r.is_compliant, "{:?}", r.violations);
        assert_eq!(r.compliance_score, 100.0);
        assert_eq!(r.satisfied_principles.len(), 7);
    }

    #[test]
    fn each_gdpr_statement_is_judged_by_its_value() {
        for (key, value, principle) in [
            (
                "legal_basis",
                "because",
                GDPRPrinciple::LawfulnessFairnessTransparency,
            ),
            (
                "purpose",
                "various future purposes",
                GDPRPrinciple::PurposeLimitation,
            ),
            (
                "data_categories",
                "name, religion",
                GDPRPrinciple::DataMinimization,
            ),
            ("rectification_period", "soon", GDPRPrinciple::Accuracy),
            (
                "retention_period",
                "as long as needed",
                GDPRPrinciple::StorageLimitation,
            ),
        ] {
            let s = with(complete_gdpr_statute(), &[(key, value)]);
            assert_eq!(gdpr(&s, principle), ControlStatus::Violated, "{key}");
        }
        // An empty statement is none.
        let s = with(complete_gdpr_statute(), &[("audit_log", "none")]);
        assert_ne!(
            gdpr(&s, GDPRPrinciple::Accountability),
            ControlStatus::Satisfied {
                basis: String::new()
            }
        );
        assert!(!framework().verify_gdpr(&[s]).is_compliant);
    }

    #[test]
    fn prose_is_not_checked_and_silence_violates() {
        let prose = statute("P", "Delete personal data after a while");
        assert!(matches!(
            gdpr(&prose, GDPRPrinciple::StorageLimitation),
            ControlStatus::NotChecked { .. }
        ));
        let silent = statute("P", "Collect personal data");
        assert_eq!(
            gdpr(&silent, GDPRPrinciple::StorageLimitation),
            ControlStatus::Violated
        );
        assert!(matches!(
            gdpr(&silent, GDPRPrinciple::Accuracy),
            ControlStatus::NotChecked { .. }
        ));
    }

    #[test]
    fn access_control_must_be_required() {
        let access = |s: Statute| {
            framework()
                .assess_iso27001(&[s])
                .into_iter()
                .find(|a| a.control == ISO27001Control::AccessControl)
                .is_some_and(|a| a.is_satisfied())
        };
        let base = || statute("A", "Access to records");
        assert!(access(base().with_precondition(attribute("userRole"))));
        assert!(access(base().with_precondition(Condition::And(
            Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
            Box::new(attribute("staff_permission")),
        ))));
        // Forbidden, optional, denied and unrelated attributes.
        assert!(!access(
            base().with_precondition(Condition::Not(Box::new(attribute("role"))))
        ));
        assert!(!access(base().with_precondition(Condition::Or(
            Box::new(attribute("role")),
            Box::new(attribute("visitor")),
        ))));
        assert!(!access(base().with_precondition(
            Condition::AttributeEquals {
                key: "authenticated".to_string(),
                value: "false".to_string(),
            }
        )));
        assert!(!access(base().with_precondition(attribute("parole"))));
    }

    #[test]
    fn declared_controls_must_name_statutes_that_can_apply() {
        let mut config = CertificationConfig::default();
        let all: Vec<String> = framework()
            .assess_iso27001(&[])
            .iter()
            .map(|a| a.control.control_id())
            .collect();
        assert_eq!(all[4], "ISO27001:A.9");
        for id in &all {
            config
                .custom_controls
                .insert(id.clone(), vec!["M".to_string()]);
        }
        let certifier = CertificationFramework::new(config);
        let manual = statute("M", "Follow the manual");
        let r = certifier.verify_iso27001(std::slice::from_ref(&manual));
        assert!(r.is_compliant, "{:?}", r.violations);
        // The mapped statute is missing.
        let r = certifier.verify_iso27001(&[statute("X", "Follow the manual")]);
        assert!(!r.is_compliant);
        assert!(r.satisfied_controls.is_empty());
        // The mapped statute can never apply.
        let dead = manual
            .with_precondition(Condition::age(ComparisonOp::LessThan, 5))
            .with_precondition(Condition::age(ComparisonOp::GreaterThan, 10));
        assert!(!certifier.verify_iso27001(&[dead]).is_compliant);
        // By parameter, for one control.
        let s = with(statute("H", "Train staff"), &[("controls", "iso27001:a.7")]);
        let r = framework().verify_iso27001(&[s]);
        assert!(
            r.satisfied_controls
                .contains(&ISO27001Control::HumanResourceSecurity)
        );
        assert!(!r.is_compliant);
    }

    #[test]
    fn one_violation_prevents_compliance() {
        let bad = with(complete_gdpr_statute(), &[("legal_basis", "because")]);
        let r = framework().verify_gdpr(&[bad]);
        assert_eq!(r.violations.len(), 1);
        assert!(r.compliance_score > 80.0);
        assert!(!r.is_compliant);
        // SOC 2: four declared criteria, one violated.
        let mut config = CertificationConfig::default();
        for a in framework().assess_soc2(&[]) {
            config
                .custom_controls
                .insert(a.control.control_id(), vec!["M".to_string()]);
        }
        let set = [
            statute("M", "Follow the manual"),
            statute("S", "Security of the building"),
        ];
        let r = CertificationFramework::new(config).verify_soc2_type2_over(&set, 180);
        assert!(r.violations.contains_key(&SOC2Criteria::Security));
        assert!(!r.is_compliant);
    }

    #[test]
    fn an_undecided_statute_satisfies_nothing() {
        let undecided = |id: &str, what: &str| {
            statute(id, what).with_precondition(Condition::Calculation {
                formula: "income * 2".to_string(),
                operator: ComparisonOp::GreaterThan,
                value: 5.0,
            })
        };
        assert!(matches!(
            can_apply(&undecided("U", "x")),
            Decision::Undecided { .. }
        ));
        let id = ISO27001Control::HumanResourceSecurity.control_id();
        let mut config = CertificationConfig::default();
        config
            .custom_controls
            .insert(id, vec!["A".to_string(), "U".to_string()]);
        let set = [statute("A", "Train staff"), undecided("U", "Screen staff")];
        let r = CertificationFramework::new(config).assess_iso27001(&set);
        assert!(r[2].is_not_checked(), "{:?}", r[2]);

        let r = framework().assess_iso27001(&[undecided("U", "Encrypt with AES-256")]);
        assert!(r[5].is_not_checked(), "{:?}", r[5]);
        // A statute that never applies fulfils nothing either.
        let dead = statute("D", "Encrypt with AES-256")
            .with_precondition(Condition::age(ComparisonOp::LessThan, 5))
            .with_precondition(Condition::age(ComparisonOp::GreaterThan, 10));
        let r = framework().assess_iso27001(&[dead]);
        assert!(!r[5].is_satisfied(), "{:?}", r[5]);
    }

    #[test]
    fn attributes_that_deny_are_no_evidence() {
        for key in ["consent_withdrawn", "noConsent", "consent_refused"] {
            let s = statute("P", "Collect personal data").with_precondition(attribute(key));
            assert!(
                !matches!(
                    gdpr(&s, GDPRPrinciple::LawfulnessFairnessTransparency),
                    ControlStatus::Satisfied { .. }
                ),
                "{key}"
            );
        }
        for key in ["permission_denied", "authentication_failed", "expired_role"] {
            let s = statute("A", "Access to records").with_precondition(attribute(key));
            assert!(
                !framework().assess_iso27001(&[s])[4].is_satisfied(),
                "{key}"
            );
        }
    }

    #[test]
    fn soc2_type_ii_needs_a_period_of_operation() {
        let mut config = CertificationConfig::default();
        for a in framework().assess_soc2(&[]) {
            config
                .custom_controls
                .insert(a.control.control_id(), vec!["M".to_string()]);
        }
        let certifier = CertificationFramework::new(config);
        let set = [statute("M", "Follow the manual")];
        let r = certifier.verify_soc2_type2(&set);
        assert_eq!(r.satisfied_criteria.len(), 5);
        assert_eq!(r.evaluation_period_days, 0);
        assert!(!r.is_compliant, "no operation was observed");
        let r = certifier.verify_soc2_type2_over(&set, 180);
        assert_eq!(r.evaluation_period_days, 180);
        assert!(r.is_compliant);
    }
}

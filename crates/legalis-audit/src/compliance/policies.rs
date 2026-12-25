//! Classification policies for the HIPAA, SOX and ISO 27001 reports.
//!
//! An audit record does not say by itself whether a decision touched
//! protected health information, belonged to a financial control or was an
//! administrator's action. The reports read that from the record's
//! `context.metadata` and from statute sets the caller supplies, and never
//! guess: a record that no rule classifies is reported as unclassified.

use crate::retention::RetentionPolicy;
use crate::{Actor, AuditRecord};
use std::collections::BTreeSet;

/// Metadata key (in `context.metadata`) that marks a record as involving
/// protected health information: `"true"` or `"false"`.
pub const PHI_METADATA_KEY: &str = "phi";

/// Metadata key that names the purpose of a disclosure (for example
/// `"treatment"`, `"public health"`, `"law enforcement"`).
pub const DISCLOSURE_PURPOSE_METADATA_KEY: &str = "disclosure_purpose";

/// Metadata key that marks a decision as part of a financial control
/// (Sarbanes-Oxley section 404): `"true"` or `"false"`.
pub const SOX_FINANCIAL_METADATA_KEY: &str = "sox_financial";

/// Metadata key that names the duty a decision performed in a financial
/// process (for example `"initiate"`, `"approve"`, `"record"`).
pub const SOX_DUTY_METADATA_KEY: &str = "sox_duty";

/// Metadata key that names the transaction a decision belongs to.
pub const SOX_TRANSACTION_METADATA_KEY: &str = "transaction_id";

/// The purpose bucket of a disclosure whose record names no purpose.
pub const UNKNOWN_PURPOSE: &str = "Unknown";

/// Status of an ISO 27001 control backed by evidence in the records.
pub const CONTROL_IMPLEMENTED: &str = "Implemented";
/// Status of an ISO 27001 control whose evidence is missing or failed.
pub const CONTROL_NOT_IMPLEMENTED: &str = "Not implemented";
/// Status of an ISO 27001 control that could not be assessed (no records,
/// or no policy to assess against).
pub const CONTROL_NOT_ASSESSED: &str = "Not assessed";

/// The trimmed metadata value of `key`, unless it is empty.
fn text<'a>(record: &'a AuditRecord, key: &str) -> Option<&'a str> {
    let value = record.context.metadata.get(key)?.trim();
    (!value.is_empty()).then_some(value)
}

/// Reads a `"true"` / `"false"` metadata flag (case-insensitive, trimmed).
pub(super) fn flag(record: &AuditRecord, key: &str) -> Option<bool> {
    let value = record.context.metadata.get(key)?.trim();
    if value.eq_ignore_ascii_case("true") {
        Some(true)
    } else if value.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

/// How the HIPAA reports recognise protected health information (PHI) and
/// the purpose of a disclosure.
///
/// A record involves PHI when its metadata flag [`PHI_METADATA_KEY`] is
/// `"true"`, or when the flag is absent and its statute is one of
/// [`HipaaPolicy::with_phi_statutes`]; a flag `"false"` excludes it. A
/// record that neither rule classifies is *unclassified*: it is not counted
/// as PHI access, and the report's status says how many there were.
///
/// Disclosures are records of external actors, except those classified as
/// not involving PHI (an unclassified external record is counted, because
/// leaving a disclosure out of the accounting is the worse error). Their
/// purpose is read from [`DISCLOSURE_PURPOSE_METADATA_KEY`] (bucket
/// [`UNKNOWN_PURPOSE`] when absent). The accounting of disclosures
/// (45 CFR 164.528(a)(1)(i)) leaves out disclosures for treatment, payment
/// and health care operations; the exempt purposes can be replaced with
/// [`HipaaPolicy::with_accounting_exempt_purposes`]. A disclosure without a
/// purpose is never exempt.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HipaaPolicy {
    phi_statutes: BTreeSet<String>,
    exempt_purposes: BTreeSet<String>,
}

impl Default for HipaaPolicy {
    fn default() -> Self {
        Self {
            phi_statutes: BTreeSet::new(),
            exempt_purposes: ["treatment", "payment", "health care operations"]
                .into_iter()
                .map(str::to_string)
                .collect(),
        }
    }
}

impl HipaaPolicy {
    /// Statutes whose decisions always involve PHI (unless a record says
    /// `phi=false`).
    #[must_use]
    pub fn with_phi_statutes<I, S>(mut self, statutes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.phi_statutes = statutes.into_iter().map(Into::into).collect();
        self
    }

    /// Purposes (compared case-insensitively) whose disclosures are left
    /// out of the accounting of disclosures.
    #[must_use]
    pub fn with_accounting_exempt_purposes<I, S>(mut self, purposes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.exempt_purposes = purposes
            .into_iter()
            .map(|p| p.into().trim().to_lowercase())
            .collect();
        self
    }

    /// `Some(true)` for PHI, `Some(false)` for a record marked as not
    /// involving PHI, `None` for an unclassified record.
    #[must_use]
    pub fn classify_phi(&self, record: &AuditRecord) -> Option<bool> {
        match flag(record, PHI_METADATA_KEY) {
            Some(value) => Some(value),
            None if self.phi_statutes.contains(&record.statute_id) => Some(true),
            None => None,
        }
    }

    /// Whether the record is a disclosure to an external party that may
    /// involve PHI: an external actor, unless the record is classified as
    /// not involving PHI. An unclassified external record counts, so that
    /// the accounting of disclosures never leaves one out silently.
    #[must_use]
    pub fn is_disclosure(&self, record: &AuditRecord) -> bool {
        matches!(record.actor, Actor::External { .. }) && self.classify_phi(record) != Some(false)
    }

    /// The disclosure purpose named by the record, or [`UNKNOWN_PURPOSE`].
    #[must_use]
    pub fn purpose(&self, record: &AuditRecord) -> String {
        record
            .context
            .metadata
            .get(DISCLOSURE_PURPOSE_METADATA_KEY)
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .map_or_else(|| UNKNOWN_PURPOSE.to_string(), str::to_string)
    }

    /// Whether a disclosure is left out of the accounting of disclosures.
    #[must_use]
    pub fn is_accounting_exempt(&self, record: &AuditRecord) -> bool {
        record
            .context
            .metadata
            .get(DISCLOSURE_PURPOSE_METADATA_KEY)
            .map(|p| p.trim().to_lowercase())
            .is_some_and(|p| !p.is_empty() && self.exempt_purposes.contains(&p))
    }
}

/// Which decisions belong to financial controls for the SOX reports: a
/// record whose metadata flag [`SOX_FINANCIAL_METADATA_KEY`] is `"true"`, or
/// whose statute is one of [`SoxPolicy::with_financial_statutes`] (a flag
/// `"false"` excludes it). The statute id text is not inspected.
///
/// For segregation of duties the policy names pairs of duties that one user
/// must not perform on the same transaction
/// ([`SoxPolicy::with_conflicting_duties`]). The duty of a record is its
/// metadata [`SOX_DUTY_METADATA_KEY`], else its statute id; the transaction
/// is [`SOX_TRANSACTION_METADATA_KEY`], else the record's subject.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SoxPolicy {
    financial_statutes: BTreeSet<String>,
    conflicting_duties: BTreeSet<(String, String)>,
}

impl SoxPolicy {
    /// Statutes whose decisions are financial-control decisions.
    #[must_use]
    pub fn with_financial_statutes<I, S>(mut self, statutes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.financial_statutes = statutes.into_iter().map(Into::into).collect();
        self
    }

    /// Pairs of duties that one user must not perform on one transaction
    /// (in either order; a pair of equal duties is ignored).
    #[must_use]
    pub fn with_conflicting_duties<I, A, B>(mut self, pairs: I) -> Self
    where
        I: IntoIterator<Item = (A, B)>,
        A: Into<String>,
        B: Into<String>,
    {
        self.conflicting_duties = pairs
            .into_iter()
            .map(|(a, b)| (a.into().trim().to_string(), b.into().trim().to_string()))
            .filter(|(a, b)| a != b)
            .map(|(a, b)| if a < b { (a, b) } else { (b, a) })
            .collect();
        self
    }

    pub(super) fn conflicting_duties(&self) -> impl Iterator<Item = (&str, &str)> {
        self.conflicting_duties
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
    }

    pub(super) fn has_conflicts(&self, duty: &str) -> bool {
        self.conflicting_duties()
            .any(|(a, b)| a == duty || b == duty)
    }

    pub(super) fn duty<'a>(&self, record: &'a AuditRecord) -> &'a str {
        text(record, SOX_DUTY_METADATA_KEY).unwrap_or(&record.statute_id)
    }

    pub(super) fn transaction(&self, record: &AuditRecord) -> String {
        text(record, SOX_TRANSACTION_METADATA_KEY)
            .map_or_else(|| record.subject_id.to_string(), str::to_string)
    }

    /// `Some(true)` for a financial-control decision, `Some(false)` for a
    /// record marked as none, `None` for an unclassified record.
    #[must_use]
    pub fn classify_financial(&self, record: &AuditRecord) -> Option<bool> {
        flag(record, SOX_FINANCIAL_METADATA_KEY).or_else(|| {
            self.financial_statutes
                .contains(&record.statute_id)
                .then_some(true)
        })
    }

    /// Whether the record is a financial-control decision.
    #[must_use]
    pub fn is_financial(&self, record: &AuditRecord) -> bool {
        self.classify_financial(record) == Some(true)
    }
}

/// What the ISO 27001 reports assess the records against.
///
/// * the retention policy for A.18.1.3 and `retention_compliant` (without
///   one, retention compliance cannot be shown: the control is
///   [`CONTROL_NOT_ASSESSED`] and `retention_compliant` is `false`);
/// * the user roles that count as administrators and operators for
///   A.12.4.3 (default `admin`, `administrator`, `operator`, compared
///   case-insensitively with [`Actor::User`] roles);
/// * the chain anchor of a later part of a log
///   ([`Iso27001Policy::with_chain_anchor`]; by default the records must
///   start the log).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Iso27001Policy {
    retention: Option<RetentionPolicy>,
    admin_roles: BTreeSet<String>,
    chain_anchor: Option<String>,
}

impl Default for Iso27001Policy {
    fn default() -> Self {
        Self {
            retention: None,
            admin_roles: ["admin", "administrator", "operator"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            chain_anchor: None,
        }
    }
}

impl Iso27001Policy {
    /// The retention policy to assess against.
    #[must_use]
    pub fn with_retention(mut self, policy: RetentionPolicy) -> Self {
        self.retention = Some(policy);
        self
    }

    /// The roles that count as administrators and operators.
    #[must_use]
    pub fn with_admin_roles<I, S>(mut self, roles: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.admin_roles = roles
            .into_iter()
            .map(|r| r.into().trim().to_lowercase())
            .collect();
        self
    }

    /// The records assessed are a later part of a log: the first one must
    /// link to `previous_hash`, the `record_hash` of the record before them,
    /// from a trusted source. Without an anchor the records must start the
    /// log (the first has no previous hash).
    #[must_use]
    pub fn with_chain_anchor(mut self, previous_hash: impl Into<String>) -> Self {
        self.chain_anchor = Some(previous_hash.into());
        self
    }

    /// The chain anchor, if one was given.
    #[must_use]
    pub fn chain_anchor(&self) -> Option<&str> {
        self.chain_anchor.as_deref()
    }

    /// The retention policy, if one was given.
    #[must_use]
    pub fn retention(&self) -> Option<&RetentionPolicy> {
        self.retention.as_ref()
    }

    /// Whether the record was made by an administrator or operator.
    #[must_use]
    pub fn is_admin_action(&self, record: &AuditRecord) -> bool {
        match &record.actor {
            Actor::User { role, .. } => self.admin_roles.contains(&role.trim().to_lowercase()),
            _ => false,
        }
    }
}

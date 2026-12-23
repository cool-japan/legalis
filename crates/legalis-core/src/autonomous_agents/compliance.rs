//! Statute evaluation behind [`ComplianceMonitorAgent::monitor`].
//!
//! Only statutes whose effect is a prohibition or an obligation are
//! compliance rules; the monitor skips grants, transfers and the other
//! effect types. Whether a statute applies is decided by
//! [`crate::applicability::assess`] (temporal validity, preconditions,
//! exceptions) on the entity's facts:
//!
//! - an applicable **prohibition** is a violation
//!   ([`ViolationKind::ProhibitionApplies`], severity
//!   [`ViolationSeverity::High`] unless the effect says otherwise);
//! - an applicable **obligation** is a violation unless the entity records
//!   it as met: the attribute `obligation_met:<statute id>` is `true`
//!   ([`ViolationKind::ObligationUnmet`], default severity
//!   [`ViolationSeverity::Medium`]);
//! - a prohibition or obligation the facts cannot decide (a missing fact,
//!   a `Custom` condition) is reported as [`ViolationKind::Undetermined`]
//!   with severity [`ViolationSeverity::Medium`]: it is never assumed
//!   away.
//!
//! An effect parameter `severity` (`low`, `medium`, `high`, `critical`)
//! overrides the default severity of a breach.

use super::{ComplianceMonitorAgent, ComplianceViolation, ViolationSeverity};
use crate::applicability::{Applicability, EntityContext, assess};
use crate::clock::{Clock, SystemClock};
use crate::{EffectType, EvaluationContext, LegalEntity, Statute};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// What a [`ComplianceViolation`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum ViolationKind {
    /// Recorded by the caller ([`ComplianceViolation::new`]).
    #[default]
    Recorded,
    /// A prohibition applies to the entity.
    ProhibitionApplies,
    /// An obligation applies and the entity does not record it as met.
    ObligationUnmet,
    /// The facts do not decide whether a prohibition or obligation applies.
    Undetermined,
}

/// The attribute that records an obligation as met.
#[must_use]
pub fn obligation_met_attribute(statute_id: &str) -> String {
    format!("obligation_met:{statute_id}")
}

fn severity_override(statute: &Statute) -> Option<ViolationSeverity> {
    match statute
        .effect
        .parameters
        .get("severity")?
        .to_ascii_lowercase()
        .as_str()
    {
        "low" => Some(ViolationSeverity::Low),
        "medium" => Some(ViolationSeverity::Medium),
        "high" => Some(ViolationSeverity::High),
        "critical" => Some(ViolationSeverity::Critical),
        _ => None,
    }
}

impl ComplianceMonitorAgent {
    /// Checks `entity` against `statutes` (see the
    /// [module documentation](self)), records every violation found and
    /// returns them. Detection times come from the system clock; see
    /// [`Self::monitor_with_clock`].
    pub fn monitor<E: LegalEntity>(
        &mut self,
        entity: &E,
        statutes: &[Statute],
    ) -> Vec<ComplianceViolation> {
        self.monitor_with_clock(entity, statutes, &SystemClock)
    }

    /// [`Self::monitor`] with detection times from `clock`.
    pub fn monitor_with_clock<E: LegalEntity + ?Sized>(
        &mut self,
        entity: &E,
        statutes: &[Statute],
        clock: &dyn Clock,
    ) -> Vec<ComplianceViolation> {
        let context = EntityContext::new(entity);
        let found = self.find_violations(&context, statutes, clock);
        for violation in &found {
            self.record_violation(violation.clone());
        }
        found
    }

    /// Checks the facts of any [`EvaluationContext`] against `statutes`,
    /// records every violation found and returns them. An obligation is met
    /// when the context's attribute `obligation_met:<statute id>` is
    /// `true`.
    pub fn monitor_context(
        &mut self,
        context: &dyn EvaluationContext,
        statutes: &[Statute],
        clock: &dyn Clock,
    ) -> Vec<ComplianceViolation> {
        let found = self.find_violations(context, statutes, clock);
        for violation in &found {
            self.record_violation(violation.clone());
        }
        found
    }

    fn find_violations(
        &self,
        context: &dyn EvaluationContext,
        statutes: &[Statute],
        clock: &dyn Clock,
    ) -> Vec<ComplianceViolation> {
        let now = clock.unix_millis();
        let mut found = Vec::new();
        for statute in statutes {
            let is_prohibition = match statute.effect.effect_type {
                EffectType::Prohibition => true,
                EffectType::Obligation => false,
                _ => continue,
            };
            let id = format!(
                "{}:{}:{}",
                self.id,
                statute.id,
                self.violations.len() + found.len()
            );
            let violation = match assess(statute, context) {
                Applicability::DoesNotApply(_) => continue,
                Applicability::Undetermined(reasons) => ComplianceViolation::new(
                    id,
                    statute.id.clone(),
                    format!(
                        "Undetermined whether {} \"{}\" applies: {}",
                        if is_prohibition {
                            "prohibition"
                        } else {
                            "obligation"
                        },
                        statute.title,
                        reasons.join("; ")
                    ),
                    ViolationSeverity::Medium,
                )
                .with_kind(ViolationKind::Undetermined)
                .with_suggestion("Provide the missing facts and check again.".to_string()),
                Applicability::Applies if is_prohibition => ComplianceViolation::new(
                    id,
                    statute.id.clone(),
                    format!(
                        "Prohibited: {} ({})",
                        statute.effect.description, statute.title
                    ),
                    severity_override(statute).unwrap_or(ViolationSeverity::High),
                )
                .with_kind(ViolationKind::ProhibitionApplies),
                Applicability::Applies => {
                    let met = context
                        .get_attribute(&obligation_met_attribute(&statute.id))
                        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
                    if met {
                        continue;
                    }
                    ComplianceViolation::new(
                        id,
                        statute.id.clone(),
                        format!(
                            "Obligation not met: {} ({})",
                            statute.effect.description, statute.title
                        ),
                        severity_override(statute).unwrap_or(ViolationSeverity::Medium),
                    )
                    .with_kind(ViolationKind::ObligationUnmet)
                    .with_suggestion(format!(
                        "Fulfil the obligation and record it with the attribute {}=true.",
                        obligation_met_attribute(&statute.id)
                    ))
                }
            };
            found.push(violation.with_detected_at(now));
        }
        found
    }
}

impl ComplianceViolation {
    /// Sets what the violation reports.
    #[must_use]
    pub fn with_kind(mut self, kind: ViolationKind) -> Self {
        self.kind = kind;
        self
    }

    /// Sets the detection time (milliseconds since the Unix epoch).
    #[must_use]
    pub fn with_detected_at(mut self, unix_millis: i64) -> Self {
        self.detected_at = unix_millis;
        self
    }

    /// What the violation reports.
    pub fn kind(&self) -> ViolationKind {
        self.kind
    }

    /// When it was detected, in milliseconds since the Unix epoch; 0 for a
    /// violation recorded without a time.
    pub fn detected_at(&self) -> i64 {
        self.detected_at
    }
}

//! Predictive violation prevention.
//!
//! A prediction for a statute states what kind of violation to expect, how
//! sure the history is, and what to do about it.
//!
//! * The **type** is the most frequent type among the violations recorded for
//!   the statute within the history window (ties: the type listed first in
//!   [`ViolationType`]). A statute without history gets the type its
//!   structure points to: an obligation with a time condition
//!   (`Duration`, `DateRange`, `Temporal`, `ResidencyDuration`) points to
//!   [`ViolationType::DeadlineMiss`], a statute with discretionary logic to
//!   [`ViolationType::ProceduralError`], anything else to
//!   [`ViolationType::NonCompliance`].
//! * The **confidence** is Laplace's rule of succession over the statute's own
//!   history: `(k + 1) / (n + 2)` for `k` recorded violations of the
//!   predicted type among `n` recorded for the statute. With no history it is
//!   `0.0`: the type then comes from the structural rule alone, which is no
//!   evidence.
//! * The **actions** are derived from the predicted type and from the
//!   statute's own conditions; nothing is invented about their cost
//!   (`estimated_effort` is `0.0` unless
//!   [`ViolationPredictor::with_effort_per_action`] was configured).

use super::SelfHealingConfig;
use crate::checks::walk::{for_each_node, statute_roots};
use legalis_core::clock::{Clock, SystemClock};
use legalis_core::{Condition, EffectType, Statute};
use serde::{Deserialize, Serialize};

/// Violation predictor
pub struct ViolationPredictor {
    config: SelfHealingConfig,
    pub(super) historical_violations: Vec<HistoricalViolation>,
    effort_per_action: f64,
}

const TYPES: [ViolationType; 5] = [
    ViolationType::DeadlineMiss,
    ViolationType::NonCompliance,
    ViolationType::DocumentationFailure,
    ViolationType::ReportingFailure,
    ViolationType::ProceduralError,
];

/// The time conditions of a statute, as text.
fn time_conditions(statute: &Statute) -> Vec<String> {
    let mut found = Vec::new();
    for_each_node(statute_roots(statute), |node| {
        if matches!(
            node,
            Condition::Duration { .. }
                | Condition::DateRange { .. }
                | Condition::Temporal { .. }
                | Condition::ResidencyDuration { .. }
        ) {
            found.push(node.to_string());
        }
    });
    found
}

impl ViolationPredictor {
    /// Create a new violation predictor
    pub fn new(config: SelfHealingConfig) -> Self {
        Self {
            config,
            historical_violations: Vec::new(),
            effort_per_action: 0.0,
        }
    }

    /// The hours one preventive action takes, for
    /// [`PreventiveAction::estimated_effort`]; `0.0` without it.
    #[must_use]
    pub fn with_effort_per_action(mut self, hours: f64) -> Self {
        self.effort_per_action = hours;
        self
    }

    /// Predict potential violations
    pub fn predict_violations(&self, statutes: &[Statute]) -> Vec<ViolationPrediction> {
        let mut predictions = Vec::new();

        if !self.config.enable_violation_prediction {
            return predictions;
        }

        for statute in statutes {
            // Analyze historical patterns
            let risk_score = self.calculate_risk_score(statute);

            if risk_score > 0.5 {
                let predicted = self.predict_violation_type(statute);
                predictions.push(ViolationPrediction {
                    id: uuid::Uuid::new_v4().to_string(),
                    statute_id: statute.id.clone(),
                    risk_score,
                    predicted_violation_type: predicted,
                    preventive_actions: self.generate_preventive_actions(statute, predicted),
                    confidence: self.calculate_prediction_confidence(statute, predicted),
                });
            }
        }

        predictions
    }

    /// Calculate risk score (0.0-1.0)
    pub(super) fn calculate_risk_score(&self, statute: &Statute) -> f64 {
        // Analyze historical violations
        let mut risk: f64 = 0.0;

        // Check complexity
        if statute.title.len() > 100 {
            risk += 0.2;
        }

        // Check for common violation patterns
        let violation_keywords = ["deadline", "mandatory", "penalty"];
        for keyword in &violation_keywords {
            if statute.title.contains(keyword) {
                risk += 0.15;
            }
        }

        f64::min(risk, 1.0)
    }

    /// The violations recorded for one statute.
    fn history_of<'a>(
        &'a self,
        statute_id: &'a str,
    ) -> impl Iterator<Item = &'a HistoricalViolation> {
        self.historical_violations
            .iter()
            .filter(move |v| v.statute_id == statute_id)
    }

    /// The type of violation to expect (see the [module documentation](crate::self_healing)).
    pub(super) fn predict_violation_type(&self, statute: &Statute) -> ViolationType {
        let counts: Vec<usize> = TYPES
            .iter()
            .map(|t| {
                self.history_of(&statute.id)
                    .filter(|v| v.violation_type == *t)
                    .count()
            })
            .collect();
        let best = counts.iter().copied().max().unwrap_or(0);
        if best > 0 {
            // The first type with the highest count.
            if let Some(i) = counts.iter().position(|c| *c == best) {
                return TYPES[i];
            }
        }
        if statute.effect.effect_type == EffectType::Obligation
            && !time_conditions(statute).is_empty()
        {
            ViolationType::DeadlineMiss
        } else if statute.discretion_logic.is_some() {
            ViolationType::ProceduralError
        } else {
            ViolationType::NonCompliance
        }
    }

    /// The actions that address `predicted` for this statute, most
    /// important first.
    pub(super) fn generate_preventive_actions(
        &self,
        statute: &Statute,
        predicted: ViolationType,
    ) -> Vec<PreventiveAction> {
        let mut texts: Vec<String> = Vec::new();
        let recorded = self.history_of(&statute.id).count();
        if recorded > 0 {
            texts.push(format!(
                "Review the {recorded} violation(s) recorded for statute {} and remove their causes",
                statute.id
            ));
        }
        match predicted {
            ViolationType::DeadlineMiss => {
                let times = time_conditions(statute);
                if times.is_empty() {
                    texts.push(format!(
                        "Record by when '{}' must be done under statute {} and schedule a reminder before then",
                        statute.effect.description, statute.id
                    ));
                }
                for time in times {
                    texts.push(format!(
                        "Track the time condition [{time}] of statute {} and alert before it expires",
                        statute.id
                    ));
                }
            }
            ViolationType::NonCompliance => texts.push(format!(
                "Check the {} precondition(s) and {} exception(s) of statute {} before acting under '{}'",
                statute.preconditions.len(),
                statute.exceptions.len(),
                statute.id,
                statute.effect.description
            )),
            ViolationType::DocumentationFailure => texts.push(format!(
                "Keep a record of each decision under statute {} showing which conditions held",
                statute.id
            )),
            ViolationType::ReportingFailure => texts.push(format!(
                "Name an owner for the reports that statute {} requires and review them on a fixed date",
                statute.id
            )),
            ViolationType::ProceduralError => texts.push(format!(
                "Write down the procedure for the discretionary step of statute {}{} and have it reviewed",
                statute.id,
                statute
                    .discretion_logic
                    .as_deref()
                    .map(|d| format!(" ({d})"))
                    .unwrap_or_default()
            )),
        }
        texts
            .into_iter()
            .enumerate()
            .map(|(i, action)| PreventiveAction {
                action,
                priority: u8::try_from(i + 1).unwrap_or(u8::MAX),
                estimated_effort: self.effort_per_action,
            })
            .collect()
    }

    /// Laplace's rule of succession over the statute's own history; 0.0
    /// without history (see the [module documentation](crate::self_healing)).
    pub(super) fn calculate_prediction_confidence(
        &self,
        statute: &Statute,
        predicted: ViolationType,
    ) -> f64 {
        let n = self.history_of(&statute.id).count();
        if n == 0 {
            return 0.0;
        }
        let k = self
            .history_of(&statute.id)
            .filter(|v| v.violation_type == predicted)
            .count();
        (k as f64 + 1.0) / (n as f64 + 2.0)
    }

    /// Learn from actual violation, forgetting what is older than the
    /// history window (measured from the system clock).
    pub fn record_violation(&mut self, violation: HistoricalViolation) {
        self.record_violation_at(violation, &SystemClock);
    }

    /// [`record_violation`](Self::record_violation) with an injected clock.
    pub fn record_violation_at(&mut self, violation: HistoricalViolation, clock: &dyn Clock) {
        self.historical_violations.push(violation);

        // Trim old data outside historical window
        let days = i64::try_from(self.config.historical_window_days).unwrap_or(i64::MAX);
        let cutoff = clock
            .now()
            .checked_sub_signed(chrono::Duration::days(days.min(365_000)))
            .unwrap_or(chrono::DateTime::<chrono::Utc>::MIN_UTC);
        self.historical_violations.retain(|v| v.timestamp > cutoff);
    }
}

/// Violation prediction
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViolationPrediction {
    /// Prediction ID
    pub id: String,
    /// Statute ID at risk
    pub statute_id: String,
    /// Risk score (0.0-1.0)
    pub risk_score: f64,
    /// Predicted violation type
    pub predicted_violation_type: ViolationType,
    /// Preventive actions
    pub preventive_actions: Vec<PreventiveAction>,
    /// Prediction confidence (0.0-1.0): Laplace's rule over the statute's
    /// own history, `0.0` without history.
    pub confidence: f64,
}

/// Type of violation
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViolationType {
    /// Missed deadline
    DeadlineMiss,
    /// Non-compliance
    NonCompliance,
    /// Documentation failure
    DocumentationFailure,
    /// Reporting failure
    ReportingFailure,
    /// Procedural error
    ProceduralError,
}

/// Preventive action recommendation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreventiveAction {
    /// Action description
    pub action: String,
    /// Priority (1 = highest)
    pub priority: u8,
    /// Estimated effort (hours): the configured hours per action, `0.0`
    /// without a configuration.
    pub estimated_effort: f64,
}

/// Historical violation record
#[derive(Debug, Clone)]
pub struct HistoricalViolation {
    pub statute_id: String,
    pub violation_type: ViolationType,
    pub timestamp: chrono::DateTime<chrono::Utc>,
    pub severity: u8,
}

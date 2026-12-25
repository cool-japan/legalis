//! Adaptive compliance strategies, computed from recorded compliance events.
//!
//! # Method
//!
//! * A **failure pattern** is a statute with more than three failed
//!   compliance events. Its **causes** are structural facts of the statute
//!   (see [`ComplianceOptimizer::optimize_strategy_at`]): time conditions,
//!   discretionary logic, exceptions, references to other statutes, and a
//!   volume of conditions above the median of the statutes examined. A
//!   statute without any such fact gets the cause "no structural cause in the
//!   statute model", never a guessed one.
//! * An **adaptive rule** per pattern monitors the statute; its confidence is
//!   the statute's measured failure rate.
//! * A **risk mitigation** per pattern and cause names the measure that
//!   answers the cause; its `effectiveness` is the share of all recorded
//!   failures that occurred in the statute (the part of the history the
//!   mitigation addresses), not a measured success rate.
//! * The **monitoring plan** checks at half the median gap between recorded
//!   failures (at least twice per typical gap), runs one automated check per
//!   cause category found, and alerts above the overall failure rate.
//! * The **cost-benefit analysis** needs a [`ComplianceCostModel`]; there are
//!   no built-in prices. Without one the fields are NaN (computed from
//!   nothing) and [`ComplianceOptimizer::try_optimize_strategy`] fails with
//!   a typed "not configured" error. NaN is not representable in JSON, so a
//!   strategy without a cost model does not round-trip through `serde_json`.
//!
//! ```
//! use legalis_verifier::self_healing::ComplianceCostModel;
//! // 1000 per rule, 200 per statute and year, 500 per failure, rules
//! // assumed to prevent 60 % of the failures of the statute they watch.
//! let model = ComplianceCostModel::new(1000.0, 200.0, 500.0, 0.6);
//! assert_eq!(model.assumed_failure_reduction, 0.6);
//! ```

use super::SelfHealingConfig;
use super::common::condition_nodes;
use crate::checks::graph::statute_references;
use crate::checks::walk::{for_each_node, statute_roots};
use crate::error::VerifierError;
use legalis_core::{Condition, Statute};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The prices and the assumption behind a [`CostBenefitAnalysis`]; none of
/// them is built in.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ComplianceCostModel {
    /// What it costs to introduce one adaptive rule.
    pub implementation_cost_per_rule: f64,
    /// What it costs per year to comply with one statute.
    pub annual_cost_per_statute: f64,
    /// What one failed compliance event costs.
    pub cost_per_failure: f64,
    /// The share (0.0-1.0) of the failures of a monitored statute that a
    /// rule is assumed to prevent. An assumption of the caller, not a
    /// finding.
    pub assumed_failure_reduction: f64,
}

impl ComplianceCostModel {
    /// A cost model.
    #[must_use]
    pub fn new(
        implementation_cost_per_rule: f64,
        annual_cost_per_statute: f64,
        cost_per_failure: f64,
        assumed_failure_reduction: f64,
    ) -> Self {
        Self {
            implementation_cost_per_rule,
            annual_cost_per_statute,
            cost_per_failure,
            assumed_failure_reduction,
        }
    }
}

/// Compliance optimizer
pub struct ComplianceOptimizer {
    config: SelfHealingConfig,
    pub(super) compliance_history: Vec<ComplianceEvent>,
    pub(super) adaptive_rules: HashMap<String, AdaptiveRule>,
    cost_model: Option<ComplianceCostModel>,
}

/// Failure pattern
#[derive(Debug, Clone)]
pub(super) struct FailurePattern {
    pub(super) statute_id: String,
    pub(super) failure_count: usize,
    pub(super) total_events: usize,
    pub(super) common_causes: Vec<String>,
}

/// The structural causes of failure in a statute, as `(category, text)`.
fn causes_of(statute: &Statute, median_nodes: usize, examined: usize) -> Vec<(String, String)> {
    let mut causes = Vec::new();
    let mut time = 0usize;
    for_each_node(statute_roots(statute), |node| {
        if matches!(
            node,
            Condition::Duration { .. }
                | Condition::DateRange { .. }
                | Condition::Temporal { .. }
                | Condition::ResidencyDuration { .. }
        ) {
            time += 1;
        }
    });
    if time > 0 {
        causes.push(("deadline".to_string(), format!("{time} time condition(s)")));
    }
    if statute.discretion_logic.is_some() {
        causes.push(("discretion".to_string(), "discretionary logic".to_string()));
    }
    if !statute.exceptions.is_empty() {
        causes.push((
            "exceptions".to_string(),
            format!("{} exception(s)", statute.exceptions.len()),
        ));
    }
    let references = statute_references(statute);
    if !references.is_empty() {
        causes.push((
            "references".to_string(),
            format!("references to other statutes ({})", references.join(", ")),
        ));
    }
    let nodes = condition_nodes(statute);
    if examined > 1 && nodes > median_nodes {
        causes.push((
            "volume".to_string(),
            format!("{nodes} condition nodes (median of the statutes examined: {median_nodes})"),
        ));
    }
    if causes.is_empty() {
        causes.push((
            "unknown".to_string(),
            "no structural cause in the statute model".to_string(),
        ));
    }
    causes
}

/// The measure that answers a cause category.
fn mitigation_for(category: &str) -> &'static str {
    match category {
        "deadline" => {
            "Automated deadline tracking with an alert before each time condition expires"
        }
        "discretion" => "A written procedure and a second reviewer for the discretionary step",
        "exceptions" => "A checklist that evaluates each exception before the statute is applied",
        "references" => "Check the referenced statutes whenever one of them changes",
        "volume" => {
            "Split the evaluation into steps per group of conditions, with a record of each"
        }
        _ => "Review the failed events one by one to find a cause the statute model does not show",
    }
}

fn median(mut values: Vec<usize>) -> usize {
    values.sort_unstable();
    values.get(values.len() / 2).copied().unwrap_or(0)
}

impl ComplianceOptimizer {
    /// Create a new compliance optimizer
    pub fn new(config: SelfHealingConfig) -> Self {
        Self {
            config,
            compliance_history: Vec::new(),
            adaptive_rules: HashMap::new(),
            cost_model: None,
        }
    }

    /// Price the strategy with `model` (see the [module documentation](crate::self_healing)).
    #[must_use]
    pub fn with_cost_model(mut self, model: ComplianceCostModel) -> Self {
        self.cost_model = Some(model);
        self
    }

    /// Optimize compliance strategy. The cost-benefit analysis is NaN
    /// unless a [`ComplianceCostModel`] was configured.
    pub fn optimize_strategy(&mut self, statutes: &[Statute]) -> ComplianceStrategy {
        if !self.config.enable_adaptive_compliance {
            return ComplianceStrategy {
                cost_benefit: Self::not_computed(),
                ..ComplianceStrategy::default()
            };
        }
        let patterns = self.analyze_compliance_failures(statutes);
        self.generate_adaptive_rules(&patterns, statutes);
        let mut rules: Vec<AdaptiveRule> = self.adaptive_rules.values().cloned().collect();
        rules.sort_by(|a, b| a.id.cmp(&b.id));
        ComplianceStrategy {
            cost_benefit: self.calculate_cost_benefit(statutes),
            risk_mitigation: self.generate_risk_mitigation(&patterns),
            monitoring_plan: self.create_monitoring_plan(&patterns),
            rules,
        }
    }

    /// [`optimize_strategy`](Self::optimize_strategy), failing when the
    /// strategy cannot be priced.
    ///
    /// # Errors
    ///
    /// [`VerifierError::NotConfigured`] without a cost model.
    pub fn try_optimize_strategy(
        &mut self,
        statutes: &[Statute],
    ) -> Result<ComplianceStrategy, VerifierError> {
        if self.cost_model.is_none() {
            return Err(VerifierError::not_configured(
                "a ComplianceCostModel (prices for rules, statutes and failures)",
            ));
        }
        Ok(self.optimize_strategy(statutes))
    }

    fn not_computed() -> CostBenefitAnalysis {
        CostBenefitAnalysis {
            implementation_cost: f64::NAN,
            annual_compliance_cost: f64::NAN,
            risk_reduction: f64::NAN,
            roi_percentage: f64::NAN,
        }
    }

    /// Analyze compliance failures: the statutes with more than three failed
    /// events, with their causes found in `statutes`.
    pub(super) fn analyze_compliance_failures(&self, statutes: &[Statute]) -> Vec<FailurePattern> {
        let mut failures: BTreeMap<&str, usize> = BTreeMap::new();
        let mut totals: BTreeMap<&str, usize> = BTreeMap::new();
        for event in &self.compliance_history {
            *totals.entry(event.statute_id.as_str()).or_default() += 1;
            if !event.success {
                *failures.entry(event.statute_id.as_str()).or_default() += 1;
            }
        }
        let median_nodes = median(statutes.iter().map(condition_nodes).collect());
        failures
            .into_iter()
            .filter(|(_, count)| *count > 3)
            .map(|(id, count)| {
                let common_causes = match statutes.iter().find(|s| s.id == id) {
                    Some(statute) => causes_of(statute, median_nodes, statutes.len())
                        .into_iter()
                        .map(|(category, text)| format!("{category}: {text}"))
                        .collect(),
                    None => vec!["unknown: the statute is not among those examined".to_string()],
                };
                FailurePattern {
                    statute_id: id.to_string(),
                    failure_count: count,
                    total_events: totals.get(id).copied().unwrap_or(count),
                    common_causes,
                }
            })
            .collect()
    }

    /// One rule per pattern, replacing the rule of an earlier call for the
    /// same statute.
    fn generate_adaptive_rules(&mut self, patterns: &[FailurePattern], _statutes: &[Statute]) {
        for pattern in patterns {
            let rule = AdaptiveRule {
                id: format!("rule-{}", pattern.statute_id),
                statute_id: pattern.statute_id.clone(),
                rule_text: format!(
                    "Enhanced monitoring for {}: {} of {} compliance events failed ({})",
                    pattern.statute_id,
                    pattern.failure_count,
                    pattern.total_events,
                    pattern.common_causes.join("; ")
                ),
                confidence: pattern.failure_count as f64 / pattern.total_events.max(1) as f64,
                effectiveness_score: 0.0,
            };

            self.adaptive_rules.insert(rule.id.clone(), rule);
        }
    }

    /// The cost-benefit analysis under the configured model; NaN without
    /// one. With `R` rules, `S` statutes, `F` recorded failures, `F_m` the
    /// failures of monitored statutes and `r` the assumed reduction:
    ///
    /// * implementation cost = `R` times the cost per rule;
    /// * annual compliance cost = `S` times the cost per statute;
    /// * risk reduction = `r * F_m / F` (0 when nothing failed);
    /// * ROI in percent = `(prevented - implementation) / implementation *
    ///   100` where prevented = `r * F_m` times the cost per failure; NaN
    ///   for an implementation cost of 0.
    fn calculate_cost_benefit(&self, statutes: &[Statute]) -> CostBenefitAnalysis {
        let Some(model) = self.cost_model else {
            return Self::not_computed();
        };
        let monitored: BTreeSet<&str> = self
            .adaptive_rules
            .values()
            .map(|r| r.statute_id.as_str())
            .collect();
        let failed = self
            .compliance_history
            .iter()
            .filter(|e| !e.success)
            .count();
        let failed_monitored = self
            .compliance_history
            .iter()
            .filter(|e| !e.success && monitored.contains(e.statute_id.as_str()))
            .count();
        let implementation = self.adaptive_rules.len() as f64 * model.implementation_cost_per_rule;
        let prevented = model.assumed_failure_reduction * failed_monitored as f64;
        CostBenefitAnalysis {
            implementation_cost: implementation,
            annual_compliance_cost: statutes.len() as f64 * model.annual_cost_per_statute,
            risk_reduction: if failed == 0 {
                0.0
            } else {
                model.assumed_failure_reduction * failed_monitored as f64 / failed as f64
            },
            roi_percentage: if implementation == 0.0 {
                f64::NAN
            } else {
                (prevented * model.cost_per_failure - implementation) / implementation * 100.0
            },
        }
    }

    /// One mitigation per pattern and cause.
    fn generate_risk_mitigation(&self, patterns: &[FailurePattern]) -> Vec<RiskMitigation> {
        let total_failures = self
            .compliance_history
            .iter()
            .filter(|e| !e.success)
            .count();
        let mut out = Vec::new();
        for pattern in patterns {
            for cause in &pattern.common_causes {
                let category = cause.split(':').next().unwrap_or("unknown");
                out.push(RiskMitigation {
                    risk: format!("{} fails ({cause})", pattern.statute_id),
                    mitigation: mitigation_for(category).to_string(),
                    effectiveness: if total_failures == 0 {
                        0.0
                    } else {
                        pattern.failure_count as f64 / total_failures as f64
                    },
                });
            }
        }
        out
    }

    /// The monitoring plan (see the [module documentation](crate::self_healing)).
    fn create_monitoring_plan(&self, patterns: &[FailurePattern]) -> MonitoringPlan {
        let mut failure_times: Vec<_> = self
            .compliance_history
            .iter()
            .filter(|e| !e.success)
            .map(|e| e.timestamp)
            .collect();
        failure_times.sort();
        let mut gaps: Vec<i64> = failure_times
            .windows(2)
            .map(|w| (w[1] - w[0]).num_seconds())
            .collect();
        gaps.sort_unstable();
        let check_frequency = match gaps.get(gaps.len() / 2) {
            None => "not scheduled: fewer than two failures recorded".to_string(),
            Some(gap) => {
                let half = (gap / 2).max(1);
                if half < 3600 {
                    format!("every {} minute(s)", (half + 59) / 60)
                } else if half < 2 * 86_400 {
                    format!("every {} hour(s)", (half + 3599) / 3600)
                } else {
                    format!("every {} day(s)", (half + 86_399) / 86_400)
                }
            }
        };
        let categories: BTreeSet<String> = patterns
            .iter()
            .flat_map(|p| p.common_causes.iter())
            .map(|c| c.split(':').next().unwrap_or("unknown").to_string())
            .collect();
        let events = self.compliance_history.len();
        let failed = self
            .compliance_history
            .iter()
            .filter(|e| !e.success)
            .count();
        MonitoringPlan {
            check_frequency,
            automated_checks: categories
                .into_iter()
                .map(|c| format!("check:{c}"))
                .collect(),
            alert_thresholds: if events == 0 {
                Vec::new()
            } else {
                vec![("failure_rate".to_string(), failed as f64 / events as f64)]
            },
        }
    }

    /// Record compliance event
    pub fn record_event(&mut self, event: ComplianceEvent) {
        self.compliance_history.push(event);
    }
}

/// Compliance strategy
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ComplianceStrategy {
    /// Adaptive rules
    pub rules: Vec<AdaptiveRule>,
    /// Cost-benefit analysis (NaN without a cost model)
    pub cost_benefit: CostBenefitAnalysis,
    /// Risk mitigation measures
    pub risk_mitigation: Vec<RiskMitigation>,
    /// Monitoring plan
    pub monitoring_plan: MonitoringPlan,
}

/// Adaptive rule
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdaptiveRule {
    /// Rule ID
    pub id: String,
    /// Statute ID
    pub statute_id: String,
    /// Rule text
    pub rule_text: String,
    /// Confidence (0.0-1.0): the measured failure rate of the statute
    pub confidence: f64,
    /// Effectiveness score (0.0-1.0); `0.0`: not measured
    pub effectiveness_score: f64,
}

/// Cost-benefit analysis
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CostBenefitAnalysis {
    /// Implementation cost
    pub implementation_cost: f64,
    /// Annual compliance cost
    pub annual_compliance_cost: f64,
    /// Risk reduction (0.0-1.0)
    pub risk_reduction: f64,
    /// ROI percentage
    pub roi_percentage: f64,
}

/// Risk mitigation measure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RiskMitigation {
    /// Risk description
    pub risk: String,
    /// Mitigation strategy
    pub mitigation: String,
    /// The share (0.0-1.0) of all recorded failures that occurred in the
    /// statute this measure addresses. Not a measured success rate.
    pub effectiveness: f64,
}

/// Monitoring plan
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MonitoringPlan {
    /// Check frequency
    pub check_frequency: String,
    /// Automated checks
    pub automated_checks: Vec<String>,
    /// Alert thresholds
    pub alert_thresholds: Vec<(String, f64)>,
}

/// Compliance event
#[derive(Debug, Clone)]
pub struct ComplianceEvent {
    pub statute_id: String,
    pub success: bool,
    pub timestamp: chrono::DateTime<chrono::Utc>,
}

//! The agent's verification run and how it learns from it.
//!
//! A run verifies the statutes with the agent's [`StatuteVerifier`](crate::StatuteVerifier) in
//! *work units*: one unit per statute (its per-statute checks,
//! [`StatuteVerifier::verify_single_report`](crate::StatuteVerifier::verify_single_report)) and two corpus units
//! (reference cycles and contradictions between statutes). Together they are
//! exactly the checks of [`StatuteVerifier::verify_report`](crate::StatuteVerifier::verify_report). The run stops
//! at the first unit that fails (the verdict is then settled); the strategy
//! only chooses the order of the units, never the verdict:
//!
//! * [`StrategyType::DepthFirst`]: statutes in depth-first order of the
//!   reference graph (a statute before the statutes it references), then
//!   the corpus units;
//! * [`StrategyType::BreadthFirst`]: the corpus units first, then statutes
//!   in breadth-first order of the reference graph;
//! * [`StrategyType::HeuristicGuided`]: statutes by ascending prediction of
//!   the first proof heuristic (a prediction near -1 means "expected to
//!   fail"), then the corpus units;
//! * [`StrategyType::ReinforcementLearning`]: statutes by descending
//!   failure rate in the agent's experience (by content digest; a statute
//!   never seen counts as 1/2), then the corpus units;
//! * [`StrategyType::Random`]: statutes in a random order drawn from the
//!   agent's seeded generator, then the corpus units;
//! * [`StrategyType::Evolutionary`]: not implemented; such a run checks
//!   nothing and reports every statute as not checked.
//!
//! **Success** is the verifier's outcome: every unit ran and passed. **The
//! reward** of a run is `1 - (p - 1) / n` when the `p`-th of `n` units
//! found the failure, and 0 when no unit failed (every order then does the
//! same work). The strategy of the next run is chosen by UCB1 (Auer,
//! Cesa-Bianchi and Fischer, "Finite-time analysis of the multiarmed bandit
//! problem", Machine Learning 47, 2002): a strategy never tried first (in
//! order), otherwise the one with the largest
//! `mean reward + sqrt(2 ln N / n_i)`, ties to the first. The proof
//! heuristics are trained on the outcome of each statute's unit (passed:
//! +1, failed: -1; statutes not decided or not run are not used).

use super::cegar::{CegarRun, run_cegar};
use super::meta::{MetaEvidence, meta_verify};
use super::{
    AutonomousAgent, AutonomousVerificationResult, GoalStatus, StrategyType, VerificationGoal,
};
use crate::checks::graph::statute_references;
use crate::checks::logic::Decision;
use crate::checks::{CheckKind, Outcome, Unchecked, VerificationReport, pipeline};
use legalis_core::Statute;
use std::collections::{HashMap, VecDeque};
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::sync::Arc;

/// The decision procedure that meta-verification tests ("can this statute
/// apply?").
pub type ApplicabilityDecider =
    Arc<dyn Fn(&Statute) -> Decision + Send + Sync + UnwindSafe + RefUnwindSafe>;

/// What one strategy earned so far.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct ArmStats {
    pub(super) pulls: u64,
    pub(super) reward_sum: f64,
}

/// One work unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Statute(usize),
    Cycles,
    Contradictions,
}

/// The full record of one run of [`AutonomousAgent::run`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct AgentRun {
    /// The 0.1.x summary.
    pub result: AutonomousVerificationResult,
    /// What the units that ran found, with the checks not carried out.
    pub report: VerificationReport,
    /// The kind of the strategy used.
    pub strategy_type: StrategyType,
    /// The number of units that ran.
    pub units_run: usize,
    /// The number of units of the corpus.
    pub units_total: usize,
    /// The reward the strategy earned (see the [module
    /// documentation](self)).
    pub reward: f64,
    /// The CEGAR runs, one per statute (empty when CEGAR is disabled).
    pub cegar: Vec<CegarRun>,
    /// The comparisons of meta-verification (empty when it is disabled).
    pub meta_evidence: MetaEvidence,
}

/// Depth-first (or breadth-first) order of the reference graph, every
/// statute once, roots in input order.
fn graph_order(statutes: &[Statute], breadth_first: bool) -> Vec<usize> {
    let mut index: HashMap<&str, usize> = HashMap::new();
    for (i, s) in statutes.iter().enumerate() {
        index.entry(s.id.as_str()).or_insert(i);
    }
    let edges: Vec<Vec<usize>> = statutes
        .iter()
        .map(|s| {
            statute_references(s)
                .iter()
                .filter_map(|id| index.get(id.as_str()).copied())
                .collect()
        })
        .collect();
    let mut seen = vec![false; statutes.len()];
    let mut order = Vec::with_capacity(statutes.len());
    for root in 0..statutes.len() {
        if seen[root] {
            continue;
        }
        if breadth_first {
            let mut queue = VecDeque::from([root]);
            seen[root] = true;
            while let Some(i) = queue.pop_front() {
                order.push(i);
                for &j in &edges[i] {
                    if !seen[j] {
                        seen[j] = true;
                        queue.push_back(j);
                    }
                }
            }
        } else {
            let mut stack = vec![root];
            while let Some(i) = stack.pop() {
                if seen[i] {
                    continue;
                }
                seen[i] = true;
                order.push(i);
                for &j in edges[i].iter().rev() {
                    if !seen[j] {
                        stack.push(j);
                    }
                }
            }
        }
    }
    order
}

fn digest_of(statute: &Statute) -> Option<String> {
    legalis_core::digest::statute_digest(statute)
        .ok()
        .map(|d| d.to_hex())
}

impl AutonomousAgent {
    /// The strategy UCB1 picks next (see the [module documentation](self)).
    pub(super) fn ucb_choice(&self) -> usize {
        if !self.config.enable_strategy_learning {
            return 0;
        }
        if let Some(untried) = self.arms.iter().position(|a| a.pulls == 0) {
            return untried;
        }
        let total: u64 = self.arms.iter().map(|a| a.pulls).sum();
        let ln_total = (total.max(1) as f64).ln();
        let mut best = 0usize;
        let mut best_score = f64::NEG_INFINITY;
        for (i, arm) in self.arms.iter().enumerate() {
            let n = arm.pulls.max(1) as f64;
            let score = arm.reward_sum / n + (2.0 * ln_total / n).sqrt();
            if score > best_score {
                best = i;
                best_score = score;
            }
        }
        best
    }

    /// The strategy with the largest mean reward so far (the first one when
    /// none was tried).
    pub(super) fn best_choice(&self) -> usize {
        let mut best = 0usize;
        let mut best_mean = f64::NEG_INFINITY;
        for (i, arm) in self.arms.iter().enumerate() {
            if arm.pulls == 0 {
                continue;
            }
            let mean = arm.reward_sum / arm.pulls as f64;
            if mean > best_mean {
                best = i;
                best_mean = mean;
            }
        }
        best
    }

    /// The order of the units under `strategy` (`Err`: the strategy is not
    /// implemented).
    fn order(
        &mut self,
        strategy: StrategyType,
        statutes: &[Statute],
        predictions: &[Vec<f64>],
    ) -> Result<Vec<Unit>, String> {
        let corpus = [Unit::Cycles, Unit::Contradictions];
        let by_input: Vec<usize> = (0..statutes.len()).collect();
        let (statute_order, corpus_first) = match strategy {
            StrategyType::DepthFirst => (graph_order(statutes, false), false),
            StrategyType::BreadthFirst => (graph_order(statutes, true), true),
            StrategyType::HeuristicGuided => {
                let mut order = by_input;
                let key = |i: &usize| predictions.get(*i).and_then(|p| p.first()).copied();
                order.sort_by(|a, b| match (key(a), key(b)) {
                    (Some(x), Some(y)) => x.total_cmp(&y),
                    _ => std::cmp::Ordering::Equal,
                });
                (order, false)
            }
            StrategyType::ReinforcementLearning => {
                let rate = |i: &usize| {
                    statutes
                        .get(*i)
                        .and_then(digest_of)
                        .and_then(|d| self.experience.get(&d).copied())
                        .map_or(0.5, |(runs, failures)| failures as f64 / runs.max(1) as f64)
                };
                let mut keyed: Vec<(usize, f64)> = by_input.iter().map(|i| (*i, rate(i))).collect();
                keyed.sort_by(|a, b| b.1.total_cmp(&a.1));
                (keyed.into_iter().map(|(i, _)| i).collect(), false)
            }
            StrategyType::Random => {
                let mut order = by_input;
                self.rng.shuffle(&mut order);
                (order, false)
            }
            StrategyType::Evolutionary => {
                return Err("the evolutionary strategy is not implemented".to_string());
            }
        };
        let statute_units = statute_order.into_iter().map(Unit::Statute);
        Ok(if corpus_first {
            corpus.into_iter().chain(statute_units).collect()
        } else {
            statute_units.chain(corpus).collect()
        })
    }

    /// Verifies `statutes` once (see the [module documentation](self)),
    /// learns from the outcome and returns the full record.
    pub fn run(&mut self, statutes: &[Statute]) -> AgentRun {
        let started = self.clock.unix_millis();
        let choice = self
            .ucb_choice()
            .min(self.strategies.len().saturating_sub(1));
        let (strategy_id, strategy_type) = match self.strategies.get(choice) {
            Some(s) => (s.id.clone(), s.strategy_type),
            None => (String::new(), StrategyType::Evolutionary),
        };

        let heuristic_predictions: Vec<Vec<f64>> = if self.config.enable_proof_heuristics {
            statutes
                .iter()
                .map(|s| {
                    let features = Self::extract_features(s);
                    self.heuristics
                        .iter()
                        .map(|h| h.predict(&features))
                        .collect()
                })
                .collect()
        } else {
            Vec::new()
        };

        let units_total = statutes.len() + 2;
        let mut report = VerificationReport::new();
        let mut per_statute: Vec<Option<Outcome>> = vec![None; statutes.len()];
        let mut units_run = 0usize;
        let mut failed_at = None;
        match self.order(strategy_type, statutes, &heuristic_predictions) {
            Ok(units) => {
                for unit in units {
                    let unit_report = match unit {
                        Unit::Statute(i) => {
                            let r = statutes
                                .get(i)
                                .map(|s| self.verifier.verify_single_report(s))
                                .unwrap_or_default();
                            if let Some(slot) = per_statute.get_mut(i) {
                                *slot = Some(r.outcome());
                            }
                            r
                        }
                        Unit::Cycles => pipeline::circular_references(statutes),
                        Unit::Contradictions => pipeline::contradictions(statutes),
                    };
                    units_run += 1;
                    let failed = unit_report.outcome() == Outcome::Failed;
                    report.merge(unit_report);
                    if failed {
                        failed_at = Some(units_run);
                        break;
                    }
                }
            }
            Err(reason) => report.push_unchecked(Unchecked::not_checked(
                CheckKind::DeadStatutes,
                statutes.iter().map(|s| s.id.clone()).collect(),
                reason,
            )),
        }
        let success = units_run == units_total && report.outcome() == Outcome::Passed;
        let reward = failed_at.map_or(0.0, |p| {
            1.0 - (p.saturating_sub(1)) as f64 / units_total as f64
        });

        let cegar: Vec<CegarRun> = if self.config.enable_cegar {
            statutes
                .iter()
                .map(|s| run_cegar(s, self.config.max_cegar_iterations))
                .collect()
        } else {
            Vec::new()
        };
        let goals: Vec<VerificationGoal> = if self.config.enable_goal_decomposition {
            statutes
                .iter()
                .map(|s| {
                    VerificationGoal::for_statute(
                        s,
                        &self.verifier,
                        self.config.max_decomposition_depth,
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        let (meta, meta_evidence) = if self.config.enable_meta_verification {
            let decider = Arc::clone(&self.decider);
            meta_verify(statutes, &*decider, &cegar, &goals, &mut self.rng)
        } else {
            (super::meta::not_carried_out(), MetaEvidence::default())
        };

        let elapsed = u64::try_from(self.clock.unix_millis().saturating_sub(started)).unwrap_or(0);
        if let Some(arm) = self.arms.get_mut(choice) {
            arm.pulls += 1;
            arm.reward_sum += reward;
        }
        if let Some(strategy) = self.strategies.get_mut(choice) {
            strategy.update_metrics(success, elapsed);
        }
        self.history
            .record_at(strategy_id.clone(), success, elapsed, &*self.clock);
        for (statute, outcome) in statutes.iter().zip(&per_statute) {
            let failed = match outcome {
                Some(Outcome::Passed) => false,
                Some(Outcome::Failed) => true,
                _ => continue,
            };
            if let Some(d) = digest_of(statute) {
                let entry = self.experience.entry(d).or_insert((0, 0));
                entry.0 += 1;
                entry.1 += u64::from(failed);
            }
        }
        if self.config.enable_proof_heuristics {
            for ((statute, outcome), predictions) in statutes
                .iter()
                .zip(&per_statute)
                .zip(&heuristic_predictions)
            {
                let target = match outcome {
                    Some(Outcome::Passed) => 1.0,
                    Some(Outcome::Failed) => -1.0,
                    _ => continue,
                };
                let features = Self::extract_features(statute);
                for (heuristic, &predicted) in self.heuristics.iter_mut().zip(predictions) {
                    heuristic.train(&features, target, predicted);
                }
            }
        }

        let result = AutonomousVerificationResult {
            success,
            strategy_used: strategy_id,
            iterations: cegar.iter().map(CegarRun::refinements).sum(),
            goals_proven: goals
                .iter()
                .filter(|g| g.status == GoalStatus::Proven)
                .count(),
            goals_failed: goals
                .iter()
                .filter(|g| g.status == GoalStatus::Failed)
                .count(),
            cegar_states: cegar
                .iter()
                .map(|r| r.to_state(self.config.max_cegar_iterations))
                .collect(),
            goals,
            heuristic_predictions,
            meta_verification: meta,
            time_ms: elapsed,
        };
        AgentRun {
            result,
            report,
            strategy_type,
            units_run,
            units_total,
            reward,
            cegar,
            meta_evidence,
        }
    }
}

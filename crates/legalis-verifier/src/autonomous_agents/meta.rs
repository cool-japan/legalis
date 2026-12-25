//! Meta-verification: differential testing of the verifier's decisions.
//!
//! The verifier's answer to "can this statute apply?" (by default the exact
//! decider [`crate::checks::logic::can_apply`]; an agent can be given
//! another one to test) is compared with two independent computations:
//!
//! * **brute-force evaluation**: legalis-core's
//!   [`legalis_core::applicability::assess`] run on generated contexts
//!   ([`brute_force_can_apply`]). For statutes whose atoms are `Age`,
//!   `Income` and `HasAttribute` conditions the generated contexts are
//!   *complete*: one value on each side of, and at, every constant (and
//!   presence / absence of every attribute) represents every class of
//!   contexts the atoms can tell apart, so finding no applying context
//!   proves that none exists. `AttributeEquals` conditions are covered by
//!   their mentioned values and one other value, which finds witnesses but
//!   is not claimed complete. Statutes with other atoms, or with a period
//!   of validity, are not compared. More than [`MAX_BRUTE_FORCE_MODELS`]
//!   contexts are sampled with a seeded [`SimRng`] (then not complete);
//! * the **CEGAR** run of the same statute
//!   ([`super::cegar::run_cegar`]).
//!
//! A brute-force witness against a "cannot apply", a complete brute-force
//! search against a "can apply", and a CEGAR verdict against the decider
//! are inconsistencies. A goal tree in which "S can apply" is proven while
//! one of its necessary-condition goals is refuted is one too. The corpus is
//! also checked for reference cycles
//! ([`crate::checks::graph::find_reference_cycles`]).
//!
//! The result is evidence from the comparisons that were made, not a proof
//! of the verifier's soundness: `is_sound` means "at least one comparison
//! was made and none disagreed",
//! `is_complete` means "every statute was decided and compared", and
//! `confidence` is the share of comparisons that agreed (0 when none was
//! made).

use super::cegar::CegarRun;
use super::{GoalStatus, MetaVerificationResult, VerificationGoal};
use crate::checks::graph::find_reference_cycles;
use crate::checks::logic::Decision;
use crate::checks::walk::for_each_node;
use legalis_core::applicability::assess;
use legalis_core::sim_rng::SimRng;
use legalis_core::{AttributeBasedContext, Condition, MAX_CONDITION_DEPTH, Statute};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The most contexts [`brute_force_can_apply`] evaluates.
pub const MAX_BRUTE_FORCE_MODELS: usize = 4096;

/// The answer of a brute-force search.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BruteForce {
    /// A generated context in which the statute applies.
    Applies {
        /// The context's attributes.
        context: BTreeMap<String, String>,
    },
    /// No generated context makes the statute apply.
    NoneFound {
        /// Whether the generated contexts represent every context (then the
        /// statute cannot apply).
        complete: bool,
        /// The number of contexts evaluated.
        evaluated: usize,
    },
    /// The statute is outside what the search covers.
    NotCompared {
        /// Why.
        reason: String,
    },
}

/// The values one variable takes in the generated contexts (`None`: the
/// attribute is absent).
type Domain = Vec<Option<String>>;

fn around(value: u64, out: &mut BTreeSet<u64>) {
    out.insert(value);
    out.insert(value.saturating_add(1));
    out.insert(value.saturating_sub(1));
}

/// The variables and their values, and whether the domains are complete.
fn domains(statute: &Statute) -> Result<(Vec<(String, Domain)>, bool), String> {
    let roots: Vec<&Condition> = statute
        .preconditions
        .iter()
        .chain(statute.exceptions.iter().map(|e| &e.condition))
        .collect();
    if roots.iter().any(|c| c.exceeds_nesting(MAX_CONDITION_DEPTH)) {
        return Err(format!(
            "a condition is nested deeper than {MAX_CONDITION_DEPTH} levels"
        ));
    }
    let validity = &statute.temporal_validity;
    if validity.effective_date.is_some() || validity.expiry_date.is_some() {
        return Err("the statute has a period of validity".to_string());
    }
    let mut ages = BTreeSet::new();
    let mut incomes = BTreeSet::new();
    let mut present: BTreeSet<String> = BTreeSet::new();
    let mut equals: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut unsupported = None;
    for_each_node(roots, |node| match node {
        Condition::And(..) | Condition::Or(..) | Condition::Not(..) => {}
        Condition::Age { value, .. } => around(u64::from(*value), &mut ages),
        Condition::Income { value, .. } => around(*value, &mut incomes),
        Condition::HasAttribute { key } => {
            present.insert(key.clone());
        }
        Condition::AttributeEquals { key, value } => {
            equals.entry(key.clone()).or_default().insert(value.clone());
        }
        other => {
            unsupported.get_or_insert_with(|| format!("{other}"));
        }
    });
    if let Some(atom) = unsupported {
        return Err(format!("the condition {atom} is not covered"));
    }
    let reserved = |k: &String| k == "age" || k == "income";
    if present.iter().any(reserved) || equals.keys().any(reserved) {
        return Err("an attribute condition names the attribute age or income".to_string());
    }
    let complete = equals.is_empty();
    let mut vars: Vec<(String, Domain)> = Vec::new();
    if !ages.is_empty() {
        ages.insert(0);
        let ages: Domain = ages
            .into_iter()
            .filter(|v| u32::try_from(*v).is_ok())
            .map(|v| Some(v.to_string()))
            .collect();
        vars.push(("age".to_string(), ages));
    }
    if !incomes.is_empty() {
        incomes.insert(0);
        vars.push((
            "income".to_string(),
            incomes.into_iter().map(|v| Some(v.to_string())).collect(),
        ));
    }
    let keys: BTreeSet<String> = present.iter().chain(equals.keys()).cloned().collect();
    for key in keys {
        let mut domain: Domain = Vec::new();
        if present.contains(&key) {
            domain.push(None);
        }
        match equals.get(&key) {
            Some(values) => {
                let mut fresh = "other".to_string();
                while values.contains(&fresh) {
                    fresh.push('_');
                }
                domain.extend(values.iter().cloned().map(Some));
                domain.push(Some(fresh));
            }
            None => domain.push(Some("present".to_string())),
        }
        vars.push((key, domain));
    }
    Ok((vars, complete))
}

/// Searches generated contexts for one in which `statute` applies (see the
/// [module documentation](self)); `rng` chooses the sample when there are
/// more than [`MAX_BRUTE_FORCE_MODELS`] contexts.
#[must_use]
pub fn brute_force_can_apply(statute: &Statute, rng: &mut SimRng) -> BruteForce {
    let (vars, complete_domains) = match domains(statute) {
        Ok(d) => d,
        Err(reason) => return BruteForce::NotCompared { reason },
    };
    let total = vars
        .iter()
        .try_fold(1usize, |acc, (_, d)| acc.checked_mul(d.len()));
    let (count, sampled) = match total {
        Some(n) if n <= MAX_BRUTE_FORCE_MODELS => (n, false),
        _ => (MAX_BRUTE_FORCE_MODELS, true),
    };
    let mut undetermined = false;
    for index in 0..count {
        let mut attributes = HashMap::new();
        let mut rest = index;
        for (name, domain) in &vars {
            let pick = if sampled {
                rng.gen_index(domain.len()).unwrap_or(0)
            } else {
                let pick = rest % domain.len();
                rest /= domain.len();
                pick
            };
            if let Some(Some(value)) = domain.get(pick) {
                attributes.insert(name.clone(), value.clone());
            }
        }
        let answer = assess(statute, &AttributeBasedContext::new(attributes.clone()));
        if answer.applies() {
            return BruteForce::Applies {
                context: attributes.into_iter().collect(),
            };
        }
        if answer.is_undetermined() {
            undetermined = true;
        }
    }
    BruteForce::NoneFound {
        complete: complete_domains && !sampled && !undetermined,
        evaluated: count,
    }
}

/// The evidence of one meta-verification beyond
/// [`MetaVerificationResult`]: the comparisons that were not made.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct MetaEvidence {
    /// The number of comparisons made.
    pub comparisons: usize,
    /// The number of comparisons that agreed.
    pub agreements: usize,
    /// Statutes (and why) for which a comparison was not made.
    pub not_compared: Vec<String>,
}

/// Whether two decisions disagree (both decided, differently).
fn disagree(a: &Decision, b: &Decision) -> bool {
    (a.is_yes() && b.is_no()) || (a.is_no() && b.is_yes())
}

fn describe(d: &Decision) -> &'static str {
    match d {
        Decision::Yes { .. } => "can apply",
        Decision::No { .. } => "cannot apply",
        _ => "undecided",
    }
}

/// Records one comparison.
fn record(
    meta: &mut MetaVerificationResult,
    evidence: &mut MetaEvidence,
    property: String,
    holds: bool,
) {
    evidence.comparisons += 1;
    if holds {
        evidence.agreements += 1;
    }
    meta.add_property(property, holds);
}

/// The result of a meta-verification that was not carried out: not sound,
/// not complete, confidence 0, nothing checked.
#[must_use]
pub fn not_carried_out() -> MetaVerificationResult {
    let mut meta = MetaVerificationResult::new();
    meta.is_sound = false;
    meta.is_complete = false;
    meta.confidence = 0.0;
    meta
}

/// Meta-verifies `decider` on `statutes` (see the [module
/// documentation](self)). `cegar` and `goals` are the CEGAR runs and goal
/// trees of the same statutes, matched by statute id and position.
#[must_use]
pub fn meta_verify(
    statutes: &[Statute],
    decider: &dyn Fn(&Statute) -> Decision,
    cegar: &[CegarRun],
    goals: &[VerificationGoal],
    rng: &mut SimRng,
) -> (MetaVerificationResult, MetaEvidence) {
    let mut meta = MetaVerificationResult::new();
    let mut evidence = MetaEvidence::default();
    let mut decided_all = true;
    for (index, statute) in statutes.iter().enumerate() {
        let verdict = decider(statute);
        if let Decision::Undecided { reason } = &verdict {
            decided_all = false;
            evidence.not_compared.push(format!(
                "statute {:?}: the decider did not decide: {reason}",
                statute.id
            ));
        }
        match brute_force_can_apply(statute, rng) {
            BruteForce::Applies { context } => {
                if !verdict.is_undecided() {
                    record(
                        &mut meta,
                        &mut evidence,
                        format!(
                            "statute {:?}: the decider's '{}' agrees with assess on the context {context:?} in which it applies",
                            statute.id,
                            describe(&verdict)
                        ),
                        !verdict.is_no(),
                    );
                }
            }
            BruteForce::NoneFound {
                complete: true,
                evaluated,
            } => {
                if !verdict.is_undecided() {
                    record(
                        &mut meta,
                        &mut evidence,
                        format!(
                            "statute {:?}: the decider's '{}' agrees with assess, which found no applying context among all {evaluated} representative contexts",
                            statute.id,
                            describe(&verdict)
                        ),
                        !verdict.is_yes(),
                    );
                }
            }
            BruteForce::NoneFound { evaluated, .. } => {
                decided_all = false;
                evidence.not_compared.push(format!(
                    "statute {:?}: no applying context among {evaluated} generated contexts, which are not complete",
                    statute.id
                ));
            }
            BruteForce::NotCompared { reason } => {
                decided_all = false;
                evidence.not_compared.push(format!(
                    "statute {:?}: brute force does not cover it: {reason}",
                    statute.id
                ));
            }
        }
        if let Some(run) = cegar
            .iter()
            .find(|r| r.statute_id == statute.id)
            .or_else(|| cegar.get(index))
        {
            let cegar_verdict = run.verdict.as_decision();
            if cegar_verdict.is_undecided() || verdict.is_undecided() {
                decided_all = false;
                evidence.not_compared.push(format!(
                    "statute {:?}: CEGAR and the decider were not both decided",
                    statute.id
                ));
            } else {
                record(
                    &mut meta,
                    &mut evidence,
                    format!(
                        "statute {:?}: CEGAR's '{}' agrees with the decider's '{}'",
                        statute.id,
                        describe(&cegar_verdict),
                        describe(&verdict)
                    ),
                    !disagree(&cegar_verdict, &verdict),
                );
            }
        }
    }
    for root in goals {
        for check in &root.subgoals {
            let refuted_child = check.subgoals.iter().any(|c| {
                c.status == GoalStatus::Failed
                    && !c.description.contains(super::goals::NOT_DECIDED_MARKER)
            });
            if !check.subgoals.is_empty() {
                record(
                    &mut meta,
                    &mut evidence,
                    format!(
                        "goal {:?}: not proven while a necessary condition is refuted",
                        check.description
                    ),
                    !(check.status == GoalStatus::Proven && refuted_child),
                );
            }
        }
    }
    let cycles = find_reference_cycles(statutes);
    meta.add_property(
        if cycles.is_empty() {
            "the statutes reference each other without cycles".to_string()
        } else {
            format!(
                "the statutes reference each other without cycles (found: {})",
                cycles
                    .iter()
                    .map(|c| c.describe())
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        },
        cycles.is_empty(),
    );
    meta.is_sound = evidence.comparisons > 0 && evidence.agreements == evidence.comparisons;
    meta.is_complete = decided_all && evidence.comparisons > 0;
    meta.confidence = if evidence.comparisons == 0 {
        0.0
    } else {
        evidence.agreements as f64 / evidence.comparisons as f64
    };
    (meta, evidence)
}

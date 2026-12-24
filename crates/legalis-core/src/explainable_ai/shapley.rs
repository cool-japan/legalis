//! Shapley values of the atoms of a condition, and minimal counterfactuals.
//!
//! # Model
//!
//! The atoms of a condition are its maximal sub-conditions that are not
//! `And` / `Or` / `Not` (equal atoms are one atom). In a context every atom
//! is true or false. The game: a coalition `S` of atoms keeps its actual
//! values, the other atoms take a *baseline* value, and `v(S)` is the truth
//! of the whole condition. The Shapley value of atom `i`
//! (Shapley, 1953; Lundberg & Lee, 2017, "A Unified Approach to Interpreting
//! Model Predictions") is
//!
//! `phi_i = sum over S not containing i of |S|! (n-|S|-1)! / n! * (v(S + i) - v(S))`
//!
//! and satisfies efficiency: `sum phi_i = f(x) - v(empty)`, where `f(x)` is 1
//! when the condition holds.
//!
//! Baselines ([`Baseline`]): `AllFalse` sets absent atoms to false;
//! `Uniform` averages over all values of the absent atoms (each equally
//! likely), the interventional value function of KernelSHAP.
//!
//! # Computation
//!
//! Up to [`ShapleyConfig::exact_limit`] atoms (default 12) the values are
//! computed exactly from the definition. Beyond that, permutation sampling
//! (Strumbelj and Kononenko, 2010) is used: for each of
//! [`ShapleyConfig::samples`] random permutations the atoms are switched
//! from baseline to actual one by one and each atom is credited with the
//! change of the outcome; the mean is an unbiased estimate and its standard
//! error is reported. The random generator is seeded
//! ([`ShapleyConfig::seed`]), so a run is reproducible.

use crate::sim_rng::SimRng;
use crate::{AttributeBasedContext, ComparisonOp, Condition};

/// Atoms that fit the bit-set representation.
pub const MAX_ATOMS: usize = 64;

/// Largest atom count for exhaustive counterfactual search.
pub const MAX_COUNTERFACTUAL_ATOMS: usize = 20;

/// Why an explanation could not be computed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ExplainError {
    /// An atom cannot be decided in the context.
    #[error("atom '{atom}' cannot be decided: {reason}")]
    Undetermined {
        /// The atom.
        atom: String,
        /// Why.
        reason: String,
    },
    /// More atoms than this module handles.
    #[error("{count} atoms; at most {max} are supported")]
    TooManyAtoms {
        /// The number of atoms.
        count: usize,
        /// The limit.
        max: usize,
    },
    /// The condition is nested deeper than evaluation accepts.
    #[error("condition nested deeper than {0} levels")]
    TooDeep(usize),
    /// No change of the facts flips the outcome.
    #[error("no change of the facts flips the outcome")]
    NoCounterfactual,
    /// `samples` is 0.
    #[error("sampling needs at least one permutation")]
    NoSamples,
}

/// The value absent atoms take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Baseline {
    /// Absent atoms are false.
    #[default]
    AllFalse,
    /// Absent atoms are averaged over all their values.
    Uniform,
}

/// How Shapley values are computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShapleyConfig {
    /// The baseline.
    pub baseline: Baseline,
    /// Largest atom count computed exactly.
    pub exact_limit: usize,
    /// Number of permutations above that.
    pub samples: usize,
    /// Seed of the sampler.
    pub seed: u64,
}

impl Default for ShapleyConfig {
    fn default() -> Self {
        Self {
            baseline: Baseline::AllFalse,
            exact_limit: 12,
            samples: 4000,
            seed: 0x0053_4841_504c_4559, // "SHAPLEY"
        }
    }
}

/// The Shapley values of a condition's atoms in a context.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapleyValues {
    /// The atoms (as text), in order of first appearance.
    pub atoms: Vec<String>,
    /// Whether each atom holds in the context.
    pub atom_values: Vec<bool>,
    /// `phi_i` for each atom.
    pub values: Vec<f64>,
    /// `v(empty)`: the outcome with every atom at the baseline.
    pub baseline_value: f64,
    /// Whether the condition holds in the context.
    pub outcome: bool,
    /// Whether the values are exact (otherwise sampled).
    pub exact: bool,
    /// Standard error of each value (zeros when exact).
    pub std_errors: Vec<f64>,
}

/// The condition with atoms replaced by variable indices.
#[derive(Debug, Clone)]
enum Formula {
    Var(usize),
    And(Box<Formula>, Box<Formula>),
    Or(Box<Formula>, Box<Formula>),
    Not(Box<Formula>),
}

impl Formula {
    fn eval(&self, bits: u64) -> bool {
        match self {
            Self::Var(i) => bits >> i & 1 == 1,
            Self::And(a, b) => a.eval(bits) && b.eval(bits),
            Self::Or(a, b) => a.eval(bits) || b.eval(bits),
            Self::Not(a) => !a.eval(bits),
        }
    }
}

const MAX_DEPTH: usize = crate::MAX_CONDITION_DEPTH;

fn build<'a>(
    condition: &'a Condition,
    atoms: &mut Vec<&'a Condition>,
    depth: usize,
) -> Result<Formula, ExplainError> {
    if depth > MAX_DEPTH {
        return Err(ExplainError::TooDeep(MAX_DEPTH));
    }
    Ok(match condition {
        Condition::And(a, b) => Formula::And(
            Box::new(build(a, atoms, depth + 1)?),
            Box::new(build(b, atoms, depth + 1)?),
        ),
        Condition::Or(a, b) => Formula::Or(
            Box::new(build(a, atoms, depth + 1)?),
            Box::new(build(b, atoms, depth + 1)?),
        ),
        Condition::Not(a) => Formula::Not(Box::new(build(a, atoms, depth + 1)?)),
        leaf => {
            // A `Composite` or `Probabilistic` atom is evaluated whole: it
            // must fit in the limit counted from the root, as it does for
            // `Condition::evaluate`.
            if leaf.exceeds_nesting(MAX_DEPTH - depth) {
                return Err(ExplainError::TooDeep(MAX_DEPTH));
            }
            let index = match atoms.iter().position(|a| *a == leaf) {
                Some(i) => i,
                None => {
                    atoms.push(leaf);
                    atoms.len() - 1
                }
            };
            Formula::Var(index)
        }
    })
}

/// A parsed condition: formula, atoms and their values.
struct Game<'a> {
    formula: Formula,
    atoms: Vec<&'a Condition>,
    /// Actual values as a bit set.
    actual: u64,
}

fn game<'a>(
    condition: &'a Condition,
    context: &AttributeBasedContext,
) -> Result<Game<'a>, ExplainError> {
    let mut atoms = Vec::new();
    let formula = build(condition, &mut atoms, 0)?;
    if atoms.len() > MAX_ATOMS {
        return Err(ExplainError::TooManyAtoms {
            count: atoms.len(),
            max: MAX_ATOMS,
        });
    }
    let mut actual = 0u64;
    for (i, atom) in atoms.iter().enumerate() {
        match atom.evaluate(context) {
            Ok(true) => actual |= 1u64 << i,
            Ok(false) => {}
            Err(e) => {
                return Err(ExplainError::Undetermined {
                    atom: atom.to_string(),
                    reason: e.to_string(),
                });
            }
        }
    }
    Ok(Game {
        formula,
        atoms,
        actual,
    })
}

fn factorial(n: usize) -> f64 {
    (1..=n).fold(1.0, |acc, k| acc * k as f64)
}

/// Computes the Shapley values of `condition`'s atoms in `context`.
///
/// # Errors
///
/// [`ExplainError`].
pub fn shapley_values(
    condition: &Condition,
    context: &AttributeBasedContext,
    config: &ShapleyConfig,
) -> Result<ShapleyValues, ExplainError> {
    let game = game(condition, context)?;
    let n = game.atoms.len();
    let outcome = game.formula.eval(game.actual);
    let atoms: Vec<String> = game.atoms.iter().map(|a| a.to_string()).collect();
    let atom_values: Vec<bool> = (0..n).map(|i| game.actual >> i & 1 == 1).collect();
    if n == 0 {
        return Ok(ShapleyValues {
            atoms,
            atom_values,
            values: Vec::new(),
            baseline_value: f64::from(u8::from(outcome)),
            outcome,
            exact: true,
            std_errors: Vec::new(),
        });
    }
    if n <= config.exact_limit.min(MAX_ATOMS.min(24)) {
        exact(&game, config.baseline, atoms, atom_values, outcome)
    } else {
        sampled(&game, config, atoms, atom_values, outcome)
    }
}

fn exact(
    game: &Game<'_>,
    baseline: Baseline,
    atoms: Vec<String>,
    atom_values: Vec<bool>,
    outcome: bool,
) -> Result<ShapleyValues, ExplainError> {
    let n = game.atoms.len();
    let full = (1u64 << n) - 1;
    let truth: Vec<f64> = (0..=full)
        .map(|bits| f64::from(u8::from(game.formula.eval(bits))))
        .collect();
    // v[S] for every coalition S (bit set of atoms that keep their value).
    let value = |coalition: u64| -> f64 {
        let kept = game.actual & coalition;
        match baseline {
            Baseline::AllFalse => truth.get(kept as usize).copied().unwrap_or(0.0),
            Baseline::Uniform => {
                let free = full & !coalition;
                let mut sum = 0.0;
                let mut count = 0.0;
                // Enumerate all subsets of the free atoms.
                let mut sub = free;
                loop {
                    sum += truth.get((kept | sub) as usize).copied().unwrap_or(0.0);
                    count += 1.0;
                    if sub == 0 {
                        break;
                    }
                    sub = (sub - 1) & free;
                }
                sum / count
            }
        }
    };
    let table: Vec<f64> = (0..=full).map(value).collect();
    let n_fact = factorial(n);
    let mut values = vec![0.0; n];
    for (i, phi) in values.iter_mut().enumerate() {
        let bit = 1u64 << i;
        for coalition in 0..=full {
            if coalition & bit != 0 {
                continue;
            }
            let size = coalition.count_ones() as usize;
            let weight = factorial(size) * factorial(n - size - 1) / n_fact;
            let with = table
                .get((coalition | bit) as usize)
                .copied()
                .unwrap_or(0.0);
            let without = table.get(coalition as usize).copied().unwrap_or(0.0);
            *phi += weight * (with - without);
        }
    }
    Ok(ShapleyValues {
        atoms,
        atom_values,
        values,
        baseline_value: table.first().copied().unwrap_or(0.0),
        outcome,
        exact: true,
        std_errors: vec![0.0; n],
    })
}

fn sampled(
    game: &Game<'_>,
    config: &ShapleyConfig,
    atoms: Vec<String>,
    atom_values: Vec<bool>,
    outcome: bool,
) -> Result<ShapleyValues, ExplainError> {
    if config.samples == 0 {
        return Err(ExplainError::NoSamples);
    }
    let n = game.atoms.len();
    let mut rng = SimRng::seed_from_u64(config.seed);
    let mut order: Vec<usize> = (0..n).collect();
    // Welford accumulators per atom.
    let mut mean = vec![0.0_f64; n];
    let mut m2 = vec![0.0_f64; n];
    let mut baseline_sum = 0.0;
    for k in 1..=config.samples {
        rng.shuffle(&mut order);
        let mut current = 0u64;
        if config.baseline == Baseline::Uniform {
            for i in 0..n {
                if rng.gen_bool(0.5).unwrap_or(false) {
                    current |= 1u64 << i;
                }
            }
        }
        let mut previous = f64::from(u8::from(game.formula.eval(current)));
        baseline_sum += previous;
        for &i in &order {
            let bit = 1u64 << i;
            if game.actual & bit != 0 {
                current |= bit;
            } else {
                current &= !bit;
            }
            let now = f64::from(u8::from(game.formula.eval(current)));
            let contribution = now - previous;
            previous = now;
            if let (Some(mu), Some(s)) = (mean.get_mut(i), m2.get_mut(i)) {
                let delta = contribution - *mu;
                *mu += delta / k as f64;
                *s += delta * (contribution - *mu);
            }
        }
    }
    let samples = config.samples as f64;
    let std_errors = m2
        .iter()
        .map(|s| {
            if config.samples > 1 {
                (s / (samples - 1.0) / samples).sqrt()
            } else {
                0.0
            }
        })
        .collect();
    Ok(ShapleyValues {
        atoms,
        atom_values,
        values: mean,
        baseline_value: baseline_sum / samples,
        outcome,
        exact: false,
        std_errors,
    })
}

// ---------------------------------------------------------------------
// Counterfactuals
// ---------------------------------------------------------------------

/// One atom to flip, and the change of the facts that flips it.
#[derive(Debug, Clone, PartialEq)]
pub struct AtomChange {
    /// The atom.
    pub atom: String,
    /// Its value now.
    pub from: bool,
    /// Its value after the change.
    pub to: bool,
    /// What to change, in words.
    pub change: String,
    /// The attribute to change, when the change is concrete.
    pub attribute: Option<String>,
    /// Its new value; `None` for "remove it" or "any other value".
    pub new_value: Option<String>,
    /// The cost of the change: relative size for numeric attributes
    /// (`|new - old| / max(1, old)`), 1 for anything else.
    pub cost: f64,
}

/// The cheapest set of changes that flips the outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct Counterfactual {
    /// The outcome now.
    pub original: bool,
    /// The outcome after the changes.
    pub flipped: bool,
    /// The changes (fewest atoms first, then lowest total cost).
    pub changes: Vec<AtomChange>,
    /// Sum of the costs.
    pub cost: f64,
}

fn complement(op: ComparisonOp) -> ComparisonOp {
    match op {
        ComparisonOp::Equal => ComparisonOp::NotEqual,
        ComparisonOp::NotEqual => ComparisonOp::Equal,
        ComparisonOp::GreaterThan => ComparisonOp::LessOrEqual,
        ComparisonOp::LessOrEqual => ComparisonOp::GreaterThan,
        ComparisonOp::GreaterOrEqual => ComparisonOp::LessThan,
        ComparisonOp::LessThan => ComparisonOp::GreaterOrEqual,
    }
}

/// The value nearest to `current` with `value op threshold`, if any.
fn nearest(op: ComparisonOp, threshold: u64, current: u64) -> Option<u64> {
    match op {
        ComparisonOp::GreaterOrEqual => Some(threshold.max(current)),
        ComparisonOp::GreaterThan => threshold.checked_add(1).map(|t| t.max(current)),
        ComparisonOp::LessOrEqual => Some(threshold.min(current)),
        ComparisonOp::LessThan => threshold.checked_sub(1).map(|t| t.min(current)),
        ComparisonOp::Equal => Some(threshold),
        ComparisonOp::NotEqual => {
            if current != threshold {
                Some(current)
            } else {
                current.checked_add(1)
            }
        }
    }
}

/// How to make `atom` take the value `to`, given the context; `None` when
/// the atom cannot be changed (no attainable value).
fn change_for(atom: &Condition, to: bool, context: &AttributeBasedContext) -> Option<AtomChange> {
    let from = !to;
    let numeric = |name: &str, op: ComparisonOp, threshold: u64, current: Option<u64>| {
        let wanted = if to { op } else { complement(op) };
        let current = current?;
        let target = nearest(wanted, threshold, current)?;
        Some(AtomChange {
            atom: atom.to_string(),
            from,
            to,
            change: format!("change {name} from {current} to {target}"),
            attribute: Some(name.to_string()),
            new_value: Some(target.to_string()),
            cost: target.abs_diff(current) as f64 / current.max(1) as f64,
        })
    };
    match atom {
        Condition::Age { operator, value } => numeric(
            "age",
            *operator,
            u64::from(*value),
            context.attributes.get("age").and_then(|v| v.parse().ok()),
        ),
        Condition::Income { operator, value } => numeric(
            "income",
            *operator,
            *value,
            context
                .attributes
                .get("income")
                .and_then(|v| v.parse().ok()),
        ),
        Condition::HasAttribute { key } => Some(if to {
            AtomChange {
                atom: atom.to_string(),
                from,
                to,
                change: format!("add the attribute '{key}'"),
                attribute: Some(key.clone()),
                new_value: Some(String::new()),
                cost: 1.0,
            }
        } else {
            AtomChange {
                atom: atom.to_string(),
                from,
                to,
                change: format!("remove the attribute '{key}'"),
                attribute: Some(key.clone()),
                new_value: None,
                cost: 1.0,
            }
        }),
        Condition::AttributeEquals { key, value } => Some(if to {
            AtomChange {
                atom: atom.to_string(),
                from,
                to,
                change: format!("set '{key}' to '{value}'"),
                attribute: Some(key.clone()),
                new_value: Some(value.clone()),
                cost: 1.0,
            }
        } else {
            AtomChange {
                atom: atom.to_string(),
                from,
                to,
                change: format!("set '{key}' to any value other than '{value}'"),
                attribute: Some(key.clone()),
                new_value: Some(format!("{value}\u{0}other")),
                cost: 1.0,
            }
        }),
        other => Some(AtomChange {
            atom: atom.to_string(),
            from,
            to,
            change: format!("make '{other}' {}", if to { "hold" } else { "fail" }),
            attribute: None,
            new_value: None,
            cost: 1.0,
        }),
    }
}

fn apply(context: &AttributeBasedContext, changes: &[AtomChange]) -> AttributeBasedContext {
    let mut attributes = context.attributes.clone();
    for change in changes {
        if let Some(key) = &change.attribute {
            match &change.new_value {
                Some(value) => {
                    attributes.insert(key.clone(), value.clone());
                }
                None => {
                    attributes.remove(key);
                }
            }
        }
    }
    AttributeBasedContext::new(attributes)
}

/// Searches the cheapest set of attribute changes that flips `condition`.
///
/// Subsets of atoms are tried by increasing size; for each subset the
/// outcome of the formula with exactly those atoms flipped must differ from
/// the current one, every flip must be attainable
/// ([`AtomChange`]), and the changed facts are re-evaluated with
/// [`Condition::evaluate`] to confirm that the outcome really flips (atoms
/// that read the same attribute can make a combination impossible). Among
/// the subsets of the smallest size the one with the lowest total cost wins
/// (first found on ties).
///
/// # Errors
///
/// [`ExplainError::NoCounterfactual`] when no combination works, and the
/// errors of [`shapley_values`] for undecidable atoms or too many atoms
/// ([`MAX_COUNTERFACTUAL_ATOMS`]).
pub fn minimal_counterfactual(
    condition: &Condition,
    context: &AttributeBasedContext,
) -> Result<Counterfactual, ExplainError> {
    let game = game(condition, context)?;
    let n = game.atoms.len();
    if n > MAX_COUNTERFACTUAL_ATOMS {
        return Err(ExplainError::TooManyAtoms {
            count: n,
            max: MAX_COUNTERFACTUAL_ATOMS,
        });
    }
    let original = game.formula.eval(game.actual);
    let mut by_size: Vec<Vec<u64>> = vec![Vec::new(); n + 1];
    for subset in 1..(1u64 << n) {
        by_size[subset.count_ones() as usize].push(subset);
    }
    for subsets in by_size.iter().skip(1) {
        let mut best: Option<Counterfactual> = None;
        for &flip in subsets {
            if game.formula.eval(game.actual ^ flip) == original {
                continue;
            }
            let mut changes = Vec::new();
            let mut feasible = true;
            for (i, atom) in game.atoms.iter().enumerate() {
                if flip >> i & 1 == 1 {
                    let now = game.actual >> i & 1 == 1;
                    match change_for(atom, !now, context) {
                        Some(change) => changes.push(change),
                        None => {
                            feasible = false;
                            break;
                        }
                    }
                }
            }
            if !feasible {
                continue;
            }
            let concrete = changes.iter().all(|c| c.attribute.is_some());
            if concrete {
                let changed = apply(context, &changes);
                if condition.evaluate(&changed) != Ok(!original) {
                    continue;
                }
            }
            let cost: f64 = changes.iter().map(|c| c.cost).sum();
            if best.as_ref().is_none_or(|b| cost < b.cost) {
                best = Some(Counterfactual {
                    original,
                    flipped: !original,
                    changes,
                    cost,
                });
            }
        }
        if let Some(found) = best {
            return Ok(found);
        }
    }
    Err(ExplainError::NoCounterfactual)
}

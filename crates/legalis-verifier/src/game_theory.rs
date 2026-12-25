//! Compliance games between stakeholders, derived from statute parameters,
//! and their Nash equilibria.
//!
//! # The payoff model
//!
//! [`try_predict_game_outcomes`] reads four integer effect parameters of
//! each statute a stakeholder is affected by ([`Stakeholder::affected_by`]):
//!
//! | Parameter | Meaning |
//! |---|---|
//! | [`COMPLIANCE_COST`] | what complying costs the stakeholder |
//! | [`COMPLIANCE_BENEFIT`] | what complying gives the stakeholder (a subsidy, a licence) |
//! | [`PENALTY`] | the expected sanction for not complying (fine times detection probability) |
//! | [`BENEFIT_TO_OTHERS`] | what one stakeholder's compliance gives each *other* stakeholder affected by the same statute |
//!
//! A parameter that is absent counts as 0; a statute that has none of the
//! four is an error (there is nothing to derive a payoff from), and so is
//! a value that is not an integer. The payoff of stakeholder `i` in a
//! strategy profile is
//!
//! ```text
//! sum over statutes s affecting i:
//!     (benefit_s - cost_s)   if i complies with s,   -penalty_s otherwise
//!   + benefit_to_others_s    for every other stakeholder affected by s who complies with s
//! ```
//!
//! Each stakeholder has the strategies *Full Compliance* (every statute
//! affecting it), *Non-Compliance* (none), and, when it differs from both,
//! *Selective Compliance*: the statutes whose own gain from complying,
//! `benefit - cost + penalty`, is positive. The model is a public-goods
//! game: with a positive benefit to others and a cost above the penalty it
//! is a prisoner's dilemma.
//!
//! # Equilibria
//!
//! A profile is a pure Nash equilibrium when no stakeholder can raise its
//! own payoff by changing only its own strategy (Nash, "Non-cooperative
//! games", Annals of Mathematics 54, 1951); [`try_detect_nash_equilibria`]
//! checks this by best-response enumeration over the outcome table and
//! refuses a table that lacks a deviation it needs. [`mixed_equilibria_2x2`]
//! gives every equilibrium of a nondegenerate two-by-two game, mixed ones
//! included, by support enumeration with exact rational arithmetic
//! (von Stengel, "Equilibrium computation for two-player games in
//! strategic and extensive form", in Nisan et al., *Algorithmic Game
//! Theory*, 2007, ch. 3).

use crate::error::VerifierError;
use crate::{GameOutcome, GameTheoreticModel, Stakeholder, Strategy};
use legalis_core::Statute;
use legalis_core::money::Ratio;
use std::collections::{BTreeSet, HashMap};

/// Effect parameter: the cost of complying.
pub const COMPLIANCE_COST: &str = "compliance_cost";
/// Effect parameter: the complier's own benefit from complying.
pub const COMPLIANCE_BENEFIT: &str = "compliance_benefit";
/// Effect parameter: the expected sanction for not complying.
pub const PENALTY: &str = "penalty";
/// Effect parameter: the benefit each other affected stakeholder draws from
/// one stakeholder's compliance.
pub const BENEFIT_TO_OTHERS: &str = "benefit_to_others";

/// The most strategy profiles [`try_predict_game_outcomes`] enumerates.
pub const MAX_PROFILES: usize = 1 << 16;

/// The name of the strategy that complies with every statute.
pub const FULL_COMPLIANCE: &str = "Full Compliance";
/// The name of the strategy that complies with the privately profitable
/// statutes only.
pub const SELECTIVE_COMPLIANCE: &str = "Selective Compliance";
/// The name of the strategy that complies with no statute.
pub const NON_COMPLIANCE: &str = "Non-Compliance";

#[derive(Debug, Clone, Copy, Default)]
struct StatutePayoff {
    cost: i64,
    benefit: i64,
    penalty: i64,
    to_others: i64,
}

impl StatutePayoff {
    fn own_gain(&self) -> Option<i64> {
        self.benefit
            .checked_sub(self.cost)?
            .checked_add(self.penalty)
    }
}

fn parameter(statute: &Statute, key: &str) -> Result<Option<i64>, VerifierError> {
    match statute.effect.parameters.get(key) {
        None => Ok(None),
        Some(text) => text.trim().parse::<i64>().map(Some).map_err(|_| {
            VerifierError::invalid_input(format!(
                "statute {:?}: parameter {key} = {text:?} is not an integer",
                statute.id
            ))
        }),
    }
}

fn payoff_of(statute: &Statute) -> Result<StatutePayoff, VerifierError> {
    let cost = parameter(statute, COMPLIANCE_COST)?;
    let benefit = parameter(statute, COMPLIANCE_BENEFIT)?;
    let penalty = parameter(statute, PENALTY)?;
    let to_others = parameter(statute, BENEFIT_TO_OTHERS)?;
    if cost.is_none() && benefit.is_none() && penalty.is_none() && to_others.is_none() {
        return Err(VerifierError::invalid_input(format!(
            "statute {:?} has none of the payoff parameters {COMPLIANCE_COST}, \
             {COMPLIANCE_BENEFIT}, {PENALTY}, {BENEFIT_TO_OTHERS}",
            statute.id
        )));
    }
    Ok(StatutePayoff {
        cost: cost.unwrap_or(0),
        benefit: benefit.unwrap_or(0),
        penalty: penalty.unwrap_or(0),
        to_others: to_others.unwrap_or(0),
    })
}

fn overflow() -> VerifierError {
    VerifierError::invalid_input("a payoff does not fit in 32 bits")
}

/// One strategy of one stakeholder: the statutes it complies with.
struct Plan {
    strategy: Strategy,
    complies: BTreeSet<String>,
}

/// The compliance game of `stakeholders` under `statutes` (see the
/// [module documentation](self) for the payoff model), with every strategy
/// profile as an outcome and the pure Nash equilibria marked.
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] when a stakeholder is affected by a
/// statute that is not among `statutes` (or by an id that several statutes
/// share), when such a statute has no payoff parameter or a parameter that
/// is not an integer, when a payoff does not fit in an `i32`, or when the
/// game has more than [`MAX_PROFILES`] profiles.
pub fn try_predict_game_outcomes(
    stakeholders: &[Stakeholder],
    statutes: &[Statute],
) -> Result<GameTheoreticModel, VerifierError> {
    let mut by_id: HashMap<&str, Vec<&Statute>> = HashMap::new();
    for statute in statutes {
        by_id.entry(statute.id.as_str()).or_default().push(statute);
    }
    let mut payoffs: HashMap<String, StatutePayoff> = HashMap::new();
    let mut affected: Vec<BTreeSet<String>> = Vec::with_capacity(stakeholders.len());
    for stakeholder in stakeholders {
        let mut set = BTreeSet::new();
        for id in &stakeholder.affected_by {
            let statute = match by_id.get(id.as_str()).map(Vec::as_slice) {
                Some([one]) => *one,
                Some(_) => {
                    return Err(VerifierError::invalid_input(format!(
                        "several statutes have the id {id:?} (stakeholder {:?})",
                        stakeholder.id
                    )));
                }
                None => {
                    return Err(VerifierError::invalid_input(format!(
                        "stakeholder {:?} is affected by statute {id:?}, which is not given",
                        stakeholder.id
                    )));
                }
            };
            payoffs.insert(id.clone(), payoff_of(statute)?);
            set.insert(id.clone());
        }
        affected.push(set);
    }

    let mut model = GameTheoreticModel::new(stakeholders.iter().map(|s| s.id.clone()).collect());
    let mut plans: Vec<Vec<Plan>> = Vec::with_capacity(stakeholders.len());
    let mut profiles: usize = 1;
    for (idx, stakeholder) in stakeholders.iter().enumerate() {
        let all = affected[idx].clone();
        let mut selective = BTreeSet::new();
        for id in &all {
            let gain = payoffs
                .get(id)
                .and_then(StatutePayoff::own_gain)
                .ok_or_else(overflow)?;
            if gain > 0 {
                selective.insert(id.clone());
            }
        }
        let mut own = vec![Plan {
            strategy: Strategy::new(&stakeholder.id, FULL_COMPLIANCE)
                .with_description("Comply with every statute affecting the stakeholder"),
            complies: all.clone(),
        }];
        if selective != all && !selective.is_empty() {
            let mut strategy = Strategy::new(&stakeholder.id, SELECTIVE_COMPLIANCE)
                .with_description(
                    "Comply only with the statutes whose own gain (benefit - cost + penalty) \
                     is positive",
                );
            strategy.statute_actions = selective.iter().cloned().collect();
            own.push(Plan {
                strategy,
                complies: selective,
            });
        }
        own.push(Plan {
            strategy: Strategy::new(&stakeholder.id, NON_COMPLIANCE)
                .with_description("Comply with no statute"),
            complies: BTreeSet::new(),
        });
        own[0].strategy.statute_actions = all.iter().cloned().collect();
        profiles = profiles
            .checked_mul(own.len())
            .filter(|n| *n <= MAX_PROFILES)
            .ok_or_else(|| {
                VerifierError::invalid_input(format!(
                    "the game has more than {MAX_PROFILES} strategy profiles"
                ))
            })?;
        for plan in &own {
            model.add_strategy(idx, plan.strategy.clone());
        }
        plans.push(own);
    }
    if stakeholders.is_empty() {
        return Ok(model);
    }

    // Enumerate the profiles in lexicographic order of strategy indices.
    let mut choice = vec![0usize; stakeholders.len()];
    loop {
        let mut row = Vec::with_capacity(stakeholders.len());
        for i in 0..stakeholders.len() {
            let mut total: i64 = 0;
            for id in &affected[i] {
                let p = payoffs.get(id).copied().unwrap_or_default();
                let own = if plans[i][choice[i]].complies.contains(id) {
                    p.benefit.checked_sub(p.cost)
                } else {
                    p.penalty.checked_neg()
                };
                total = own
                    .and_then(|v| total.checked_add(v))
                    .ok_or_else(overflow)?;
                for j in 0..stakeholders.len() {
                    if j != i
                        && affected[j].contains(id)
                        && plans[j][choice[j]].complies.contains(id)
                    {
                        total = total.checked_add(p.to_others).ok_or_else(overflow)?;
                    }
                }
            }
            row.push(i32::try_from(total).map_err(|_| overflow())?);
        }
        let names: Vec<String> = (0..stakeholders.len())
            .map(|i| plans[i][choice[i]].strategy.name.clone())
            .collect();
        let description = names
            .iter()
            .zip(stakeholders)
            .map(|(n, s)| format!("{}: {n}", s.id))
            .collect::<Vec<_>>()
            .join(", ");
        model.add_outcome(GameOutcome {
            strategies: names,
            payoffs: row,
            is_nash_equilibrium: false,
            description,
        });
        // Next profile.
        let mut k = stakeholders.len();
        loop {
            if k == 0 {
                let flags = equilibrium_flags(&model)?;
                for (outcome, flag) in model.outcomes.iter_mut().zip(flags) {
                    outcome.is_nash_equilibrium = flag;
                }
                return Ok(model);
            }
            k -= 1;
            choice[k] += 1;
            if choice[k] < plans[k].len() {
                break;
            }
            choice[k] = 0;
        }
    }
}

/// The strategy names of each player: the strategies of the model when it
/// lists any for that player, otherwise the names its outcomes use.
fn strategy_sets(model: &GameTheoreticModel) -> Vec<Vec<String>> {
    let players = model.stakeholders.len();
    (0..players)
        .map(|i| {
            let listed: Vec<String> = model
                .strategies
                .get(i)
                .map(|s| s.iter().map(|s| s.name.clone()).collect())
                .unwrap_or_default();
            if listed.is_empty() {
                let mut seen = BTreeSet::new();
                model
                    .outcomes
                    .iter()
                    .filter_map(|o| o.strategies.get(i).cloned())
                    .filter(|n| seen.insert(n.clone()))
                    .collect()
            } else {
                listed
            }
        })
        .collect()
}

/// For each outcome: `Some(true/false)` when its equilibrium status is
/// decided by the table, `None` when a needed deviation is missing.
fn decide(model: &GameTheoreticModel) -> Result<Vec<Result<bool, String>>, VerifierError> {
    let players = model.stakeholders.len();
    let mut table: HashMap<&[String], &[i32]> = HashMap::new();
    for (n, outcome) in model.outcomes.iter().enumerate() {
        if outcome.strategies.len() != players || outcome.payoffs.len() != players {
            return Err(VerifierError::invalid_input(format!(
                "outcome {n} has {} strategies and {} payoffs for {players} players",
                outcome.strategies.len(),
                outcome.payoffs.len()
            )));
        }
        if let Some(previous) = table.insert(&outcome.strategies, &outcome.payoffs)
            && previous != outcome.payoffs.as_slice()
        {
            return Err(VerifierError::invalid_input(format!(
                "the profile ({}) has two different payoff vectors",
                outcome.strategies.join(", ")
            )));
        }
    }
    let sets = strategy_sets(model);
    let mut decided = Vec::with_capacity(model.outcomes.len());
    for outcome in &model.outcomes {
        let mut verdict: Result<bool, String> = Ok(true);
        'players: for i in 0..players {
            for alternative in &sets[i] {
                if *alternative == outcome.strategies[i] {
                    continue;
                }
                let mut deviation = outcome.strategies.clone();
                deviation[i] = alternative.clone();
                match table.get(deviation.as_slice()) {
                    Some(payoffs) => {
                        if payoffs[i] > outcome.payoffs[i] {
                            verdict = Ok(false);
                            break 'players;
                        }
                    }
                    None => {
                        verdict = Err(format!(
                            "the table has no outcome for ({}), needed to decide ({})",
                            deviation.join(", "),
                            outcome.strategies.join(", ")
                        ));
                    }
                }
            }
        }
        decided.push(verdict);
    }
    Ok(decided)
}

fn equilibrium_flags(model: &GameTheoreticModel) -> Result<Vec<bool>, VerifierError> {
    decide(model)?
        .into_iter()
        .map(|v| v.map_err(VerifierError::invalid_input))
        .collect()
}

/// The outcomes of `model` that are pure Nash equilibria, computed from
/// the payoffs (the outcomes' `is_nash_equilibrium` flags are not read).
///
/// A player's strategies are those the model lists for it, or, when it
/// lists none, the names its outcomes use.
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] when an outcome has the wrong number of
/// strategies or payoffs, when one profile has two payoff vectors, or when
/// the table lacks an outcome needed to decide whether a profile is an
/// equilibrium (a unilateral deviation from a profile that no strictly
/// better deviation already refutes).
pub fn try_detect_nash_equilibria(
    model: &GameTheoreticModel,
) -> Result<Vec<&GameOutcome>, VerifierError> {
    let flags = equilibrium_flags(model)?;
    Ok(model
        .outcomes
        .iter()
        .zip(flags)
        .filter_map(|(o, f)| f.then_some(o))
        .collect())
}

/// The outcomes whose equilibrium status the table decides and which are
/// equilibria; outcomes it cannot decide are left out.
pub(crate) fn decided_equilibria(model: &GameTheoreticModel) -> Vec<&GameOutcome> {
    match decide(model) {
        Ok(decided) => model
            .outcomes
            .iter()
            .zip(decided)
            .filter_map(|(o, d)| matches!(d, Ok(true)).then_some(o))
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// A Nash equilibrium of a two-player game in mixed strategies.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MixedEquilibrium {
    /// For each player, the probability of each of its strategies (in the
    /// order of [`MixedEquilibrium::strategies`]).
    pub probabilities: Vec<Vec<Ratio>>,
    /// For each player, its strategy names.
    pub strategies: Vec<Vec<String>>,
    /// The expected payoff of each player.
    pub expected_payoffs: Vec<Ratio>,
}

impl MixedEquilibrium {
    /// Whether every player plays one strategy with probability 1.
    #[must_use]
    pub fn is_pure(&self) -> bool {
        self.probabilities
            .iter()
            .all(|p| p.iter().filter(|r| !r.is_zero()).count() == 1)
    }
}

fn exact(err: legalis_core::money::MoneyError) -> VerifierError {
    VerifierError::invalid_input(format!("exact arithmetic: {err}"))
}

fn r(n: i32) -> Ratio {
    Ratio::from_int(i64::from(n))
}

/// Every Nash equilibrium (pure and mixed) of a nondegenerate game of two
/// players with two strategies each.
///
/// The game is read from the outcome table: `a[i][j]` and `b[i][j]` are the
/// payoffs of the two players when the first plays its strategy `i` and
/// the second its strategy `j`. A pure profile is an equilibrium when
/// neither player gains by deviating; the fully mixed equilibrium, when it
/// exists, makes each player indifferent between its two strategies: the
/// second player plays its first strategy with probability
/// `q = (a11 - a01) / (a00 - a01 - a10 + a11)` and the first player its
/// first strategy with `p = (b11 - b10) / (b00 - b01 - b10 + b11)`, both
/// strictly between 0 and 1. In a nondegenerate game the supports of an
/// equilibrium have equal size (von Stengel 2007, Proposition 3.3), so
/// these are all of them.
///
/// # Errors
///
/// [`VerifierError::Unsupported`] for a game that is not two-by-two or is
/// degenerate (a player has equal payoffs for its two strategies against
/// some pure strategy of the other: its equilibria may form a continuum);
/// [`VerifierError::InvalidInput`] when the table is not a complete
/// two-by-two table.
pub fn mixed_equilibria_2x2(
    model: &GameTheoreticModel,
) -> Result<Vec<MixedEquilibrium>, VerifierError> {
    if model.stakeholders.len() != 2 {
        return Err(VerifierError::unsupported(format!(
            "mixed equilibria of games with {} players",
            model.stakeholders.len()
        )));
    }
    let sets = strategy_sets(model);
    if sets.iter().any(|s| s.len() != 2) {
        return Err(VerifierError::unsupported(format!(
            "mixed equilibria of a {}x{} game (only 2x2)",
            sets[0].len(),
            sets[1].len()
        )));
    }
    let mut a = [[0i32; 2]; 2];
    let mut b = [[0i32; 2]; 2];
    for i in 0..2 {
        for j in 0..2 {
            let profile = [sets[0][i].clone(), sets[1][j].clone()];
            let outcome = model
                .outcomes
                .iter()
                .find(|o| o.strategies.as_slice() == profile.as_slice())
                .ok_or_else(|| {
                    VerifierError::invalid_input(format!(
                        "the table has no outcome for ({})",
                        profile.join(", ")
                    ))
                })?;
            if outcome.payoffs.len() != 2 {
                return Err(VerifierError::invalid_input(format!(
                    "outcome ({}) has {} payoffs",
                    profile.join(", "),
                    outcome.payoffs.len()
                )));
            }
            a[i][j] = outcome.payoffs[0];
            b[i][j] = outcome.payoffs[1];
        }
    }
    for k in 0..2 {
        if a[0][k] == a[1][k] || b[k][0] == b[k][1] {
            return Err(VerifierError::unsupported(
                "a degenerate 2x2 game (a player is indifferent against a pure strategy)",
            ));
        }
    }
    let zero = Ratio::from_int(0);
    let one = Ratio::from_int(1);
    let pure = |i: usize, j: usize| -> MixedEquilibrium {
        let unit = |k: usize| {
            (0..2)
                .map(|n| if n == k { one } else { zero })
                .collect::<Vec<_>>()
        };
        MixedEquilibrium {
            probabilities: vec![unit(i), unit(j)],
            strategies: sets.clone(),
            expected_payoffs: vec![r(a[i][j]), r(b[i][j])],
        }
    };
    let mut out = Vec::new();
    for i in 0..2 {
        for j in 0..2 {
            if a[i][j] > a[1 - i][j] && b[i][j] > b[i][1 - j] {
                out.push(pure(i, j));
            }
        }
    }
    // q: probability of the second player's first strategy that makes the
    // first player indifferent: q a00 + (1-q) a01 = q a10 + (1-q) a11.
    let q_den = i64::from(a[0][0]) - i64::from(a[0][1]) - i64::from(a[1][0]) + i64::from(a[1][1]);
    let p_den = i64::from(b[0][0]) - i64::from(b[0][1]) - i64::from(b[1][0]) + i64::from(b[1][1]);
    if q_den != 0 && p_den != 0 {
        let q = Ratio::new(i128::from(a[1][1]) - i128::from(a[0][1]), i128::from(q_den))
            .map_err(exact)?;
        let p = Ratio::new(i128::from(b[1][1]) - i128::from(b[1][0]), i128::from(p_den))
            .map_err(exact)?;
        if q > zero && q < one && p > zero && p < one {
            let q1 = one.checked_sub(q).map_err(exact)?;
            let p1 = one.checked_sub(p).map_err(exact)?;
            // Expected payoff of the first player: its payoff for its first
            // strategy against the mix (equal to the second, by indifference).
            let u = q
                .checked_mul(r(a[0][0]))
                .and_then(|x| q1.checked_mul(r(a[0][1])).and_then(|y| x.checked_add(y)))
                .map_err(exact)?;
            let v = p
                .checked_mul(r(b[0][0]))
                .and_then(|x| p1.checked_mul(r(b[1][0])).and_then(|y| x.checked_add(y)))
                .map_err(exact)?;
            out.push(MixedEquilibrium {
                probabilities: vec![vec![p, p1], vec![q, q1]],
                strategies: sets.clone(),
                expected_payoffs: vec![u, v],
            });
        }
    }
    Ok(out)
}

//! Utilities, the Nash bargaining solution and Pareto optimality for
//! single-issue negotiations.
//!
//! # Model
//!
//! The issue is one real number `x` (a price, an amount of damages, a
//! number of days). Every agent has a reservation value `r` (the worst
//! outcome it accepts), an aspiration level `a` (the outcome it hopes for)
//! and a [`PreferenceDirection`]: an agent that prefers higher values has
//! `a > r`, one that prefers lower values has `a < r`. Its utility is
//! linear between the two points and capped at the aspiration level:
//!
//! - prefers higher: `u(x) = min(1, (x - r) / (a - r))`
//! - prefers lower: `u(x) = min(1, (r - x) / (r - a))`
//!
//! so `u(r) = 0` (the disagreement point), `u(a) = 1`, and `u(x) < 0` for
//! outcomes the agent rejects.
//!
//! # Nash bargaining solution
//!
//! Nash (1950), "The Bargaining Problem", *Econometrica* 18(2): the
//! solution maximises the product of the gains over the disagreement point,
//! `prod_i u_i(x)`, over the outcomes every agent prefers to disagreement
//! (`u_i(x) > 0` for all `i`). The logarithm of the product,
//! `sum_i ln u_i(x)`, is a sum of logarithms of capped linear functions,
//! hence concave, and strictly concave wherever at least one utility is
//! below its cap; it is maximised by bisection on the sign of its
//! derivative, which is strictly decreasing.
//! Where every utility is at its cap the product is 1, its global maximum,
//! on a whole interval; the solution is then that interval's midpoint (or
//! its finite end when the interval is unbounded).
//!
//! # Pareto optimality
//!
//! `x` is Pareto optimal when no other outcome is at least as good for
//! every agent and better for one. Every utility above is monotone in `x`,
//! so an outcome that dominates `x` exists exactly when a small move up or
//! down does: moving up helps an agent that prefers higher values and has
//! not reached its aspiration (`x < a`) and hurts no agent that prefers
//! lower values (all of them have `x < a`); moving down is symmetric.

use super::{MultiPartyNegotiation, NegotiationAgent, Proposal};
use std::fmt;

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// Which way an agent's utility grows along the negotiated value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum PreferenceDirection {
    /// The agent prefers higher values (a seller, a claimant); requires
    /// aspiration level > reservation value. The default, matching
    /// [`NegotiationAgent::evaluate_proposal`].
    #[default]
    Higher,
    /// The agent prefers lower values (a buyer, a defendant); requires
    /// aspiration level < reservation value.
    Lower,
}

impl fmt::Display for PreferenceDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Higher => write!(f, "prefers higher values"),
            Self::Lower => write!(f, "prefers lower values"),
        }
    }
}

/// Why a negotiation question cannot be answered.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum NegotiationError {
    /// The negotiation has no agents.
    #[error("the negotiation has no agents")]
    NoAgents,
    /// An agent's reservation value and aspiration level do not define a
    /// utility for its preference direction.
    #[error(
        "agent {agent}: reservation {reservation} and aspiration {aspiration} do not fit an agent that {direction}"
    )]
    InvalidAgent {
        /// The agent id.
        agent: String,
        /// Its reservation value.
        reservation: f64,
        /// Its aspiration level.
        aspiration: f64,
        /// Its preference direction.
        direction: PreferenceDirection,
    },
    /// The value is not a finite number.
    #[error("value {0} is not finite")]
    NonFiniteValue(f64),
}

impl NegotiationAgent {
    /// Sets the preference direction (builder style).
    #[must_use]
    pub fn with_preference(mut self, direction: PreferenceDirection) -> Self {
        self.preference = direction;
        self
    }

    /// Sets the preference direction.
    pub fn set_preference(&mut self, direction: PreferenceDirection) {
        self.preference = direction;
    }

    /// The preference direction.
    pub fn preference(&self) -> PreferenceDirection {
        self.preference
    }

    /// The reservation value.
    pub fn reservation_value(&self) -> f64 {
        self.reservation_value
    }

    /// The aspiration level.
    pub fn aspiration_level(&self) -> f64 {
        self.aspiration_level
    }

    fn check(&self) -> Result<(), NegotiationError> {
        let (r, a) = (self.reservation_value, self.aspiration_level);
        let ok = r.is_finite()
            && a.is_finite()
            && match self.preference {
                PreferenceDirection::Higher => a > r,
                PreferenceDirection::Lower => a < r,
            };
        if ok {
            Ok(())
        } else {
            Err(NegotiationError::InvalidAgent {
                agent: self.id.clone(),
                reservation: r,
                aspiration: a,
                direction: self.preference,
            })
        }
    }

    /// The agent's utility of outcome `value` (see the
    /// [module documentation](self)): 0 at the reservation value, 1 at
    /// and beyond the aspiration level, negative for rejected outcomes.
    ///
    /// # Errors
    ///
    /// [`NegotiationError::InvalidAgent`] when the reservation value and
    /// aspiration level do not fit the preference direction;
    /// [`NegotiationError::NonFiniteValue`] for a non-finite `value`.
    pub fn utility(&self, value: f64) -> Result<f64, NegotiationError> {
        self.check()?;
        if !value.is_finite() {
            return Err(NegotiationError::NonFiniteValue(value));
        }
        Ok(self.utility_unchecked(value))
    }

    fn utility_unchecked(&self, value: f64) -> f64 {
        let (r, a) = (self.reservation_value, self.aspiration_level);
        let linear = match self.preference {
            PreferenceDirection::Higher => (value - r) / (a - r),
            PreferenceDirection::Lower => (r - value) / (r - a),
        };
        linear.min(1.0)
    }
}

impl MultiPartyNegotiation {
    fn checked_agents(&self) -> Result<&[NegotiationAgent], NegotiationError> {
        if self.agents.is_empty() {
            return Err(NegotiationError::NoAgents);
        }
        for agent in &self.agents {
            agent.check()?;
        }
        Ok(&self.agents)
    }

    /// The Nash bargaining solution (see the [module documentation](self)).
    ///
    /// `Ok(None)` when no outcome gives every agent more than its
    /// reservation value (no zone of agreement).
    ///
    /// # Errors
    ///
    /// [`NegotiationError::NoAgents`] or [`NegotiationError::InvalidAgent`].
    pub fn try_nash_bargaining_solution(&self) -> Result<Option<f64>, NegotiationError> {
        let agents = self.checked_agents()?;
        let mut lo = f64::NEG_INFINITY; // utilities of "higher" agents are > 0 above
        let mut hi = f64::INFINITY; // utilities of "lower" agents are > 0 below
        let mut cap_lo = f64::NEG_INFINITY; // all "higher" agents capped at or above
        let mut cap_hi = f64::INFINITY; // all "lower" agents capped at or below
        for agent in agents {
            match agent.preference {
                PreferenceDirection::Higher => {
                    lo = lo.max(agent.reservation_value);
                    cap_lo = cap_lo.max(agent.aspiration_level);
                }
                PreferenceDirection::Lower => {
                    hi = hi.min(agent.reservation_value);
                    cap_hi = cap_hi.min(agent.aspiration_level);
                }
            }
        }
        if lo >= hi {
            return Ok(None);
        }
        // Every utility is at its cap on [cap_lo, cap_hi] (when non-empty):
        // the product is 1 there, its maximum.
        if cap_lo <= cap_hi {
            let x = match (cap_lo.is_finite(), cap_hi.is_finite()) {
                (true, true) => cap_lo + (cap_hi - cap_lo) / 2.0,
                (true, false) => cap_lo,
                (false, true) => cap_hi,
                (false, false) => return Ok(None), // unreachable: agents exist
            };
            return Ok(Some(x));
        }
        // Otherwise some utility is below its cap everywhere, so the log
        // product is strictly concave on (lo, hi); both ends are finite
        // because cap_lo > cap_hi needs agents of both directions.
        // d/dx ln u_i(x): slope / linear part below the cap, 0 at the cap.
        let derivative = |x: f64| -> f64 {
            agents
                .iter()
                .map(|agent| {
                    let (r, a) = (agent.reservation_value, agent.aspiration_level);
                    let (linear, slope) = match agent.preference {
                        PreferenceDirection::Higher => ((x - r) / (a - r), 1.0 / (a - r)),
                        PreferenceDirection::Lower => ((r - x) / (r - a), -1.0 / (r - a)),
                    };
                    if linear < 1.0 { slope / linear } else { 0.0 }
                })
                .sum()
        };
        Ok(Some(bisect_decreasing_root(&derivative, lo, hi)))
    }

    /// The Nash bargaining solution, or `None` when there are no agents,
    /// an agent is invalid (see [`NegotiationAgent::utility`]) or there is
    /// no zone of agreement. [`Self::try_nash_bargaining_solution`] says
    /// which.
    pub fn nash_bargaining_solution(&self) -> Option<f64> {
        self.try_nash_bargaining_solution().ok().flatten()
    }

    /// Computes the Nash bargaining solution and, when one exists, records
    /// it as the agreed value: every agent accepts it, since it gives each
    /// more than its reservation value.
    ///
    /// # Errors
    ///
    /// As [`Self::try_nash_bargaining_solution`].
    pub fn conclude(&mut self) -> Result<Option<f64>, NegotiationError> {
        let solution = self.try_nash_bargaining_solution()?;
        if let Some(x) = solution {
            self.agreed_value = Some(x);
            self.agreement_reached = true;
        }
        Ok(solution)
    }

    /// The value agreed on, once [`Self::conclude`] or an accepted
    /// proposal ([`Self::submit_proposal`]) settled the negotiation.
    pub fn agreed_value(&self) -> Option<f64> {
        self.agreed_value
    }

    /// The proposals submitted so far.
    pub fn proposals(&self) -> &[Proposal] {
        &self.proposals
    }

    /// Whether every agent accepts `value`, i.e. prefers it to
    /// disagreement or is indifferent (`u_i(value) >= 0`).
    ///
    /// # Errors
    ///
    /// As [`NegotiationAgent::utility`], and [`NegotiationError::NoAgents`].
    pub fn try_is_individually_rational(&self, value: f64) -> Result<bool, NegotiationError> {
        let agents = self.checked_agents()?;
        let mut all = true;
        for agent in agents {
            all &= agent.utility(value)? >= 0.0;
        }
        Ok(all)
    }

    /// [`Self::try_is_individually_rational`], `false` when it fails.
    pub fn is_individually_rational(&self, value: f64) -> bool {
        self.try_is_individually_rational(value).unwrap_or(false)
    }

    /// Whether `value` is Pareto optimal (see the
    /// [module documentation](self)).
    ///
    /// # Errors
    ///
    /// As [`NegotiationAgent::utility`], and [`NegotiationError::NoAgents`].
    pub fn try_is_pareto_optimal(&self, value: f64) -> Result<bool, NegotiationError> {
        let agents = self.checked_agents()?;
        if !value.is_finite() {
            return Err(NegotiationError::NonFiniteValue(value));
        }
        let up_helps = agents
            .iter()
            .any(|a| a.preference == PreferenceDirection::Higher && value < a.aspiration_level);
        let up_hurts = agents
            .iter()
            .any(|a| a.preference == PreferenceDirection::Lower && value >= a.aspiration_level);
        let down_helps = agents
            .iter()
            .any(|a| a.preference == PreferenceDirection::Lower && value > a.aspiration_level);
        let down_hurts = agents
            .iter()
            .any(|a| a.preference == PreferenceDirection::Higher && value <= a.aspiration_level);
        // Pareto optimal: no move helps someone without hurting someone.
        let up_dominates = up_helps && !up_hurts;
        let down_dominates = down_helps && !down_hurts;
        Ok(!up_dominates && !down_dominates)
    }

    /// A submitted proposal that Pareto-dominates `value`: at least as good
    /// for every agent and better for one.
    ///
    /// # Errors
    ///
    /// As [`NegotiationAgent::utility`], and [`NegotiationError::NoAgents`].
    pub fn dominating_proposal(&self, value: f64) -> Result<Option<&Proposal>, NegotiationError> {
        let agents = self.checked_agents()?;
        let base: Vec<f64> = agents
            .iter()
            .map(|a| a.utility(value))
            .collect::<Result<_, _>>()?;
        for proposal in &self.proposals {
            if !proposal.value.is_finite() {
                continue;
            }
            let mut weakly = true;
            let mut strictly = false;
            for (agent, b) in agents.iter().zip(&base) {
                let u = agent.utility_unchecked(proposal.value);
                weakly &= u >= *b;
                strictly |= u > *b;
            }
            if weakly && strictly {
                return Ok(Some(proposal));
            }
        }
        Ok(None)
    }
}

/// The point where a strictly decreasing function crosses zero on
/// `(lo, hi)`, by bisection to the last representable midpoint: the
/// maximiser of a strictly concave function given its derivative. The
/// derivative is `+inf`-like near `lo` and `-inf`-like near `hi`, where the
/// log product's arguments vanish.
fn bisect_decreasing_root(f: &dyn Fn(f64) -> f64, lo: f64, hi: f64) -> f64 {
    let (mut a, mut b) = (lo, hi);
    for _ in 0..2_000 {
        let m = a + (b - a) / 2.0;
        if m <= a || m >= b {
            break;
        }
        let v = f(m);
        if v > 0.0 {
            a = m;
        } else if v < 0.0 {
            b = m;
        } else {
            return m;
        }
    }
    a + (b - a) / 2.0
}

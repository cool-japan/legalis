//! The privacy accountant: a budget, the costs charged against it, and the
//! refusal of any release that would exceed it.

use std::fmt;

use super::convert::{advanced_epsilon_units, pure_to_rho_units, zcdp_to_epsilon_units};
use super::param::{Delta, Epsilon, Rho};
use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};

/// Magic bytes of an encoded [`PrivacyAccountant`]: `"LGYA"`.
pub const ACCOUNTANT_MAGIC: [u8; 4] = *b"LGYA";
/// Format version of the encodings of [`crate::dp`].
pub const DP_FORMAT_VERSION: u8 = 1;

const WHAT: &str = "privacy accountant";

/// The privacy cost of one release, in the notion its mechanism satisfies.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PrivacyCost {
    /// Pure ε-differential privacy.
    Pure {
        /// ε.
        epsilon: Epsilon,
    },
    /// Approximate (ε, δ)-differential privacy.
    Approximate {
        /// ε.
        epsilon: Epsilon,
        /// δ.
        delta: Delta,
    },
    /// ρ-zero-concentrated differential privacy (Bun and Steinke 2016).
    Zcdp {
        /// ρ.
        rho: Rho,
    },
}

impl PrivacyCost {
    /// A pure ε cost.
    #[must_use]
    pub const fn pure(epsilon: Epsilon) -> Self {
        Self::Pure { epsilon }
    }

    /// An (ε, δ) cost.
    #[must_use]
    pub const fn approximate(epsilon: Epsilon, delta: Delta) -> Self {
        Self::Approximate { epsilon, delta }
    }

    /// A ρ-zCDP cost.
    #[must_use]
    pub const fn zcdp(rho: Rho) -> Self {
        Self::Zcdp { rho }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::Pure { .. } => "pure epsilon",
            Self::Approximate { .. } => "(epsilon, delta)",
            Self::Zcdp { .. } => "zCDP rho",
        }
    }
}

impl fmt::Display for PrivacyCost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pure { epsilon } => write!(f, "epsilon {epsilon}"),
            Self::Approximate { epsilon, delta } => {
                write!(f, "(epsilon {epsilon}, delta {delta})")
            }
            Self::Zcdp { rho } => write!(f, "rho {rho}"),
        }
    }
}

impl fmt::Debug for PrivacyCost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// A plan for advanced composition: at most `max_queries` releases, each
/// at most `(per_query_epsilon, per_query_delta)`, with the extra failure
/// probability `slack` (δ' of Dwork, Rothblum and Vadhan 2010).
///
/// The theorem holds for adaptively chosen mechanisms only when the
/// number of releases and the per-release bound are fixed in advance, so
/// both are part of the plan and every charge is checked against them.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct AdvancedComposition {
    per_query_epsilon: Epsilon,
    per_query_delta: Delta,
    max_queries: u32,
    slack: Delta,
}

impl AdvancedComposition {
    /// A plan; see the type documentation.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a zero per-query ε, zero queries or
    /// a zero slack.
    pub fn new(
        per_query_epsilon: Epsilon,
        per_query_delta: Delta,
        max_queries: u32,
        slack: Delta,
    ) -> Result<Self> {
        if per_query_epsilon.is_zero() || max_queries == 0 || slack.is_zero() {
            return Err(CryptoError::malformed(
                "advanced composition plan",
                "per-query epsilon, query count and slack must be positive",
            ));
        }
        Ok(Self {
            per_query_epsilon,
            per_query_delta,
            max_queries,
            slack,
        })
    }

    /// The per-release ε bound.
    #[must_use]
    pub const fn per_query_epsilon(&self) -> Epsilon {
        self.per_query_epsilon
    }

    /// The per-release δ bound.
    #[must_use]
    pub const fn per_query_delta(&self) -> Delta {
        self.per_query_delta
    }

    /// The number of releases planned.
    #[must_use]
    pub const fn max_queries(&self) -> u32 {
        self.max_queries
    }

    /// The slack δ'.
    #[must_use]
    pub const fn slack(&self) -> Delta {
        self.slack
    }

    /// The total (ε, δ) guarantee of the whole plan: the better of basic
    /// composition `(kε₀, kδ₀)` and advanced composition
    /// `(√(2k ln(1/δ'))ε₀ + kε₀(e^ε₀ − 1), kδ₀ + δ')` that fits `budget`,
    /// or the advanced one when neither fits.
    fn total(&self, budget: (Epsilon, Delta)) -> Result<(u128, u128)> {
        let k = u128::from(self.max_queries);
        let basic_e = self
            .per_query_epsilon
            .units()
            .checked_mul(k)
            .ok_or_else(|| CryptoError::limit("composition"))?;
        let basic_d = self
            .per_query_delta
            .units()
            .checked_mul(k)
            .ok_or_else(|| CryptoError::limit("composition"))?;
        let adv_e = advanced_epsilon_units(self.per_query_epsilon, self.max_queries, self.slack)?;
        let adv_d = basic_d
            .checked_add(self.slack.units())
            .ok_or_else(|| CryptoError::limit("composition"))?;
        if basic_e <= budget.0.units() && basic_d <= budget.1.units() {
            Ok((basic_e, basic_d))
        } else {
            Ok((adv_e, adv_d))
        }
    }
}

/// How the costs of an (ε, δ) budget add up.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum Composition {
    /// Basic composition: the εs add, the δs add (Dwork et al. 2006).
    Basic,
    /// Advanced composition under a fixed plan.
    Advanced(AdvancedComposition),
}

/// A total privacy budget.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum PrivacyBudget {
    /// Pure ε. Accepts pure costs only.
    Pure {
        /// The total ε.
        epsilon: Epsilon,
    },
    /// (ε, δ). Accepts pure and (ε, δ) costs.
    Approximate {
        /// The total ε.
        epsilon: Epsilon,
        /// The total δ.
        delta: Delta,
        /// The composition rule.
        composition: Composition,
    },
    /// ρ-zCDP. Accepts zCDP costs and pure costs (converted to ½ε²).
    Zcdp {
        /// The total ρ.
        rho: Rho,
    },
}

impl PrivacyBudget {
    /// A pure ε budget.
    #[must_use]
    pub const fn pure(epsilon: Epsilon) -> Self {
        Self::Pure { epsilon }
    }

    /// An (ε, δ) budget with basic composition.
    #[must_use]
    pub const fn approximate(epsilon: Epsilon, delta: Delta) -> Self {
        Self::Approximate {
            epsilon,
            delta,
            composition: Composition::Basic,
        }
    }

    /// An (ε, δ) budget under an advanced-composition plan.
    #[must_use]
    pub const fn advanced(epsilon: Epsilon, delta: Delta, plan: AdvancedComposition) -> Self {
        Self::Approximate {
            epsilon,
            delta,
            composition: Composition::Advanced(plan),
        }
    }

    /// A ρ-zCDP budget.
    #[must_use]
    pub const fn zcdp(rho: Rho) -> Self {
        Self::Zcdp { rho }
    }
}

/// Proof that a cost was charged to an accountant. A mechanism releases
/// only against a `Charge` of exactly its own cost, and consumes it.
///
/// Not `Clone`: one charge pays for one release.
#[derive(Debug, PartialEq, Eq)]
pub struct Charge {
    cost: PrivacyCost,
}

impl Charge {
    /// The cost that was charged.
    #[must_use]
    pub const fn cost(&self) -> PrivacyCost {
        self.cost
    }
}

/// Tracks the privacy spent against a [`PrivacyBudget`] and refuses any
/// charge that would exceed it, with [`CryptoError::BudgetExhausted`].
///
/// A refused charge changes nothing. The state (budget and amounts spent)
/// has a versioned byte encoding so that a budget survives restarts:
/// persist it after every charge and before the release it pays for.
/// Restoring an older snapshot refunds everything charged since; keep the
/// state where that cannot happen (the encoding has no integrity
/// protection of its own: wrap it in an [`crate::aead`] envelope or a
/// signed record if the storage is not trusted).
///
/// # Example
///
/// ```
/// use legalis_crypto::dp::{Epsilon, PrivacyAccountant, PrivacyBudget, PrivacyCost};
///
/// let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(Epsilon::parse("1")?))?;
/// let tenth = PrivacyCost::pure(Epsilon::parse("0.1")?);
/// for _ in 0..10 {
///     acc.charge(tenth)?;
/// }
/// let err = acc.charge(tenth).unwrap_err();
/// assert!(err.is_budget_exhausted());
/// let restored = PrivacyAccountant::from_bytes(&acc.to_bytes())?;
/// assert_eq!(restored, acc);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivacyAccountant {
    budget: PrivacyBudget,
    spent_epsilon: u128,
    spent_delta: u128,
    spent_rho: u128,
    releases: u64,
}

impl PrivacyAccountant {
    /// A fresh accountant for `budget`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a zero budget, or an
    /// advanced-composition plan whose total does not fit the budget.
    pub fn new(budget: PrivacyBudget) -> Result<Self> {
        validate_budget(&budget)?;
        Ok(Self {
            budget,
            spent_epsilon: 0,
            spent_delta: 0,
            spent_rho: 0,
            releases: 0,
        })
    }

    /// The budget.
    #[must_use]
    pub const fn budget(&self) -> PrivacyBudget {
        self.budget
    }

    /// The number of releases charged.
    #[must_use]
    pub const fn releases(&self) -> u64 {
        self.releases
    }

    /// What has been spent, in the budget's terms. Under an
    /// advanced-composition plan: the per-query bounds times the number of
    /// releases (basic sums), which is not the composed guarantee; the
    /// composed guarantee of the whole plan is fixed when the accountant is
    /// created.
    #[must_use]
    pub fn spent(&self) -> PrivacyCost {
        match self.budget {
            PrivacyBudget::Pure { .. } => PrivacyCost::Pure {
                epsilon: Epsilon::from_units(self.spent_epsilon).unwrap_or(Epsilon::ZERO),
            },
            PrivacyBudget::Approximate { .. } => PrivacyCost::Approximate {
                epsilon: Epsilon::from_units(self.spent_epsilon).unwrap_or(Epsilon::ZERO),
                delta: Delta::from_units(self.spent_delta).unwrap_or(Delta::ZERO),
            },
            PrivacyBudget::Zcdp { .. } => PrivacyCost::Zcdp {
                rho: Rho::from_units(self.spent_rho).unwrap_or(Rho::ZERO),
            },
        }
    }

    /// What the budget still allows, in its own terms. Under an
    /// advanced-composition plan this is the per-release bound while
    /// releases remain, and zero once the plan is used up.
    #[must_use]
    pub fn remaining(&self) -> PrivacyCost {
        match self.budget {
            PrivacyBudget::Pure { epsilon } => PrivacyCost::Pure {
                epsilon: sub_epsilon(epsilon, self.spent_epsilon),
            },
            PrivacyBudget::Approximate {
                epsilon,
                delta,
                composition: Composition::Basic,
            } => PrivacyCost::Approximate {
                epsilon: sub_epsilon(epsilon, self.spent_epsilon),
                delta: Delta::from_units(delta.units().saturating_sub(self.spent_delta))
                    .unwrap_or(Delta::ZERO),
            },
            PrivacyBudget::Approximate {
                composition: Composition::Advanced(plan),
                ..
            } => {
                if self.releases < u64::from(plan.max_queries) {
                    PrivacyCost::Approximate {
                        epsilon: plan.per_query_epsilon,
                        delta: plan.per_query_delta,
                    }
                } else {
                    PrivacyCost::Approximate {
                        epsilon: Epsilon::ZERO,
                        delta: Delta::ZERO,
                    }
                }
            }
            PrivacyBudget::Zcdp { rho } => PrivacyCost::Zcdp {
                rho: Rho::from_units(rho.units().saturating_sub(self.spent_rho))
                    .unwrap_or(Rho::ZERO),
            },
        }
    }

    /// For a zCDP budget: the (ε, δ) guarantee of what has been spent so
    /// far at the given δ (Bun and Steinke 2016, Proposition 1.3).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] for other budgets;
    /// [`CryptoError::Malformed`] for δ = 0.
    pub fn spent_as_approximate(&self, delta: Delta) -> Result<Epsilon> {
        match self.budget {
            PrivacyBudget::Zcdp { .. } => {
                Epsilon::from_units(zcdp_to_epsilon_units(self.spent_rho, delta)?)
            }
            _ => Err(CryptoError::unsupported(
                "converting a non-zCDP budget to (epsilon, delta)",
            )),
        }
    }

    /// Checks that `cost` could be charged now, without charging it.
    ///
    /// # Errors
    ///
    /// As for [`PrivacyAccountant::charge`].
    pub fn check(&self, cost: PrivacyCost) -> Result<()> {
        self.apply(&[cost]).map(|_| ())
    }

    /// Charges `cost`, or refuses it and changes nothing.
    ///
    /// # Errors
    ///
    /// * [`CryptoError::BudgetExhausted`] when the cost would exceed the
    ///   budget (or, under an advanced-composition plan, the per-release
    ///   bound or the number of releases);
    /// * [`CryptoError::Unsupported`] for a cost of a notion the budget
    ///   cannot account (an (ε, δ) cost against a pure or zCDP budget, a
    ///   zCDP cost against a pure or (ε, δ) budget);
    /// * [`CryptoError::Malformed`] for a zero cost.
    pub fn charge(&mut self, cost: PrivacyCost) -> Result<Charge> {
        let next = self.apply(&[cost])?;
        *self = next;
        Ok(Charge { cost })
    }

    /// Charges every cost of `costs` or none of them.
    ///
    /// # Errors
    ///
    /// As for [`PrivacyAccountant::charge`]; the `requested` amount of a
    /// refusal is the first cost that did not fit.
    pub fn charge_all(&mut self, costs: &[PrivacyCost]) -> Result<Vec<Charge>> {
        let next = self.apply(costs)?;
        *self = next;
        Ok(costs.iter().map(|&cost| Charge { cost }).collect())
    }

    fn apply(&self, costs: &[PrivacyCost]) -> Result<Self> {
        let mut next = self.clone();
        for &cost in costs {
            next.apply_one(cost)?;
        }
        Ok(next)
    }

    fn apply_one(&mut self, cost: PrivacyCost) -> Result<()> {
        let zero = match cost {
            PrivacyCost::Pure { epsilon } => epsilon.is_zero(),
            PrivacyCost::Approximate { epsilon, delta } => epsilon.is_zero() && delta.is_zero(),
            PrivacyCost::Zcdp { rho } => rho.is_zero(),
        };
        if zero {
            return Err(CryptoError::malformed(
                WHAT,
                "a release must cost something",
            ));
        }
        let exhausted = |this: &Self| CryptoError::BudgetExhausted {
            requested: Box::new(cost),
            remaining: Box::new(this.remaining()),
        };
        let refuse = |budget: &str| {
            CryptoError::unsupported(format!(
                "a {} cost cannot be charged to a {budget} budget",
                cost.name()
            ))
        };
        match self.budget {
            PrivacyBudget::Pure { epsilon: total } => {
                let PrivacyCost::Pure { epsilon } = cost else {
                    return Err(refuse("pure epsilon"));
                };
                let sum = self.spent_epsilon.checked_add(epsilon.units());
                match sum {
                    Some(s) if s <= total.units() => self.spent_epsilon = s,
                    _ => return Err(exhausted(self)),
                }
            }
            PrivacyBudget::Approximate {
                epsilon: total_e,
                delta: total_d,
                composition,
            } => {
                let (e, d) = match cost {
                    PrivacyCost::Pure { epsilon } => (epsilon, Delta::ZERO),
                    PrivacyCost::Approximate { epsilon, delta } => (epsilon, delta),
                    PrivacyCost::Zcdp { .. } => {
                        return Err(refuse("(epsilon, delta)"));
                    }
                };
                match composition {
                    Composition::Basic => {
                        let se = self.spent_epsilon.checked_add(e.units());
                        let sd = self.spent_delta.checked_add(d.units());
                        match (se, sd) {
                            (Some(se), Some(sd))
                                if se <= total_e.units() && sd <= total_d.units() =>
                            {
                                self.spent_epsilon = se;
                                self.spent_delta = sd;
                            }
                            _ => return Err(exhausted(self)),
                        }
                    }
                    Composition::Advanced(plan) => {
                        if e > plan.per_query_epsilon
                            || d > plan.per_query_delta
                            || self.releases >= u64::from(plan.max_queries)
                        {
                            return Err(exhausted(self));
                        }
                        self.spent_epsilon = self.spent_epsilon.saturating_add(e.units());
                        self.spent_delta = self.spent_delta.saturating_add(d.units());
                    }
                }
            }
            PrivacyBudget::Zcdp { rho: total } => {
                let r = match cost {
                    PrivacyCost::Pure { epsilon } => pure_to_rho_units(epsilon)?,
                    PrivacyCost::Zcdp { rho } => rho.units(),
                    PrivacyCost::Approximate { .. } => return Err(refuse("zCDP")),
                };
                match self.spent_rho.checked_add(r) {
                    Some(s) if s <= total.units() => self.spent_rho = s,
                    _ => return Err(exhausted(self)),
                }
            }
        }
        self.releases = self
            .releases
            .checked_add(1)
            .ok_or_else(|| CryptoError::limit("release counter"))?;
        Ok(())
    }

    /// The versioned encoding of the state.
    ///
    /// | Field | Size |
    /// |---|---|
    /// | magic `"LGYA"`, version `0x01` | 5 |
    /// | kind: `0x01` pure, `0x02` (ε, δ) basic, `0x03` (ε, δ) advanced, `0x04` zCDP | 1 |
    /// | budget: pure ε; or ε, δ; or ε, δ, ε₀, δ₀, `u32` k, δ'; or ρ (each `u128` grid units) | 16 each |
    /// | spent ε, spent δ, spent ρ (`u128` units; those the kind does not use are zero) | 48 |
    /// | releases (`u64`) | 8 |
    ///
    /// All integers are big-endian.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(128);
        out.extend_from_slice(&ACCOUNTANT_MAGIC);
        out.push(DP_FORMAT_VERSION);
        match self.budget {
            PrivacyBudget::Pure { epsilon } => {
                out.push(1);
                out.extend_from_slice(&epsilon.units().to_be_bytes());
            }
            PrivacyBudget::Approximate {
                epsilon,
                delta,
                composition: Composition::Basic,
            } => {
                out.push(2);
                out.extend_from_slice(&epsilon.units().to_be_bytes());
                out.extend_from_slice(&delta.units().to_be_bytes());
            }
            PrivacyBudget::Approximate {
                epsilon,
                delta,
                composition: Composition::Advanced(plan),
            } => {
                out.push(3);
                out.extend_from_slice(&epsilon.units().to_be_bytes());
                out.extend_from_slice(&delta.units().to_be_bytes());
                out.extend_from_slice(&plan.per_query_epsilon.units().to_be_bytes());
                out.extend_from_slice(&plan.per_query_delta.units().to_be_bytes());
                out.extend_from_slice(&plan.max_queries.to_be_bytes());
                out.extend_from_slice(&plan.slack.units().to_be_bytes());
            }
            PrivacyBudget::Zcdp { rho } => {
                out.push(4);
                out.extend_from_slice(&rho.units().to_be_bytes());
            }
        }
        out.extend_from_slice(&self.spent_epsilon.to_be_bytes());
        out.extend_from_slice(&self.spent_delta.to_be_bytes());
        out.extend_from_slice(&self.spent_rho.to_be_bytes());
        out.extend_from_slice(&self.releases.to_be_bytes());
        out
    }

    /// Parses [`PrivacyAccountant::to_bytes`]. Every invariant is checked
    /// again (amounts spent within the budget, unused fields zero).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] or [`CryptoError::UnsupportedVersion`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(WHAT, bytes);
        r.header(&ACCOUNTANT_MAGIC, DP_FORMAT_VERSION)?;
        let u128_of = |r: &mut Reader<'_>| -> Result<u128> { Ok(u128::from_be_bytes(r.array()?)) };
        let budget = match r.u8()? {
            1 => PrivacyBudget::pure(Epsilon::from_units(u128_of(&mut r)?)?),
            2 => PrivacyBudget::approximate(
                Epsilon::from_units(u128_of(&mut r)?)?,
                Delta::from_units(u128_of(&mut r)?)?,
            ),
            3 => {
                let e = Epsilon::from_units(u128_of(&mut r)?)?;
                let d = Delta::from_units(u128_of(&mut r)?)?;
                let pe = Epsilon::from_units(u128_of(&mut r)?)?;
                let pd = Delta::from_units(u128_of(&mut r)?)?;
                let k = r.u32()?;
                let slack = Delta::from_units(u128_of(&mut r)?)?;
                PrivacyBudget::advanced(e, d, AdvancedComposition::new(pe, pd, k, slack)?)
            }
            4 => PrivacyBudget::zcdp(Rho::from_units(u128_of(&mut r)?)?),
            other => {
                return Err(CryptoError::malformed(
                    WHAT,
                    format!("unknown budget kind {other}"),
                ));
            }
        };
        let spent_epsilon = u128_of(&mut r)?;
        let spent_delta = u128_of(&mut r)?;
        let spent_rho = u128_of(&mut r)?;
        let releases = r.u64()?;
        r.finish()?;
        let mut acc = Self::new(budget)?;
        let consistent = match budget {
            PrivacyBudget::Pure { epsilon } => {
                spent_epsilon <= epsilon.units() && spent_delta == 0 && spent_rho == 0
            }
            PrivacyBudget::Approximate {
                epsilon,
                delta,
                composition,
            } => {
                spent_rho == 0
                    && match composition {
                        Composition::Basic => {
                            spent_epsilon <= epsilon.units() && spent_delta <= delta.units()
                        }
                        Composition::Advanced(plan) => {
                            let k = u128::from(releases);
                            releases <= u64::from(plan.max_queries)
                                && spent_epsilon <= plan.per_query_epsilon.units().saturating_mul(k)
                                && spent_delta <= plan.per_query_delta.units().saturating_mul(k)
                        }
                    }
            }
            PrivacyBudget::Zcdp { rho } => {
                spent_rho <= rho.units() && spent_epsilon == 0 && spent_delta == 0
            }
        };
        let positive_or_fresh =
            releases > 0 || (spent_epsilon == 0 && spent_delta == 0 && spent_rho == 0);
        if !consistent || !positive_or_fresh {
            return Err(CryptoError::malformed(
                WHAT,
                "amounts spent are inconsistent with the budget",
            ));
        }
        acc.spent_epsilon = spent_epsilon;
        acc.spent_delta = spent_delta;
        acc.spent_rho = spent_rho;
        acc.releases = releases;
        Ok(acc)
    }
}

base64url_text_impls!(PrivacyAccountant, "a base64url privacy accountant state");

fn sub_epsilon(total: Epsilon, spent: u128) -> Epsilon {
    Epsilon::from_units(total.units().saturating_sub(spent)).unwrap_or(Epsilon::ZERO)
}

fn validate_budget(budget: &PrivacyBudget) -> Result<()> {
    let zero = match budget {
        PrivacyBudget::Pure { epsilon } => epsilon.is_zero(),
        PrivacyBudget::Approximate { epsilon, .. } => epsilon.is_zero(),
        PrivacyBudget::Zcdp { rho } => rho.is_zero(),
    };
    if zero {
        return Err(CryptoError::malformed(WHAT, "the budget must be positive"));
    }
    if let PrivacyBudget::Approximate {
        epsilon,
        delta,
        composition: Composition::Advanced(plan),
    } = budget
    {
        let k = u128::from(plan.max_queries);
        if plan
            .per_query_epsilon
            .units()
            .checked_mul(k)
            .is_none_or(|v| v > super::param::MAX_EPSILON * super::param::EPSILON_SCALE)
        {
            return Err(CryptoError::limit(
                "advanced-composition plan: queries times per-query epsilon above 10^6",
            ));
        }
        let (e, d) = plan.total((*epsilon, *delta))?;
        if e > epsilon.units() || d > delta.units() {
            return Err(CryptoError::malformed(
                WHAT,
                format!(
                    "the advanced-composition plan needs (epsilon {}, delta {}), more than the budget",
                    Epsilon::from_units(e).map_or_else(|_| "too large".into(), |v| v.to_string()),
                    Delta::from_units(d).map_or_else(|_| "too large".into(), |v| v.to_string()),
                ),
            ));
        }
    }
    Ok(())
}

//! Mechanisms on integer-valued queries: Laplace (pure ε), Gaussian
//! (zCDP, or calibrated for a target (ε, δ)), randomised response, and the
//! exponential mechanism by permute-and-flip.
//!
//! Every mechanism releases only against a [`Charge`] of its own cost, so
//! a release that was not paid for cannot happen. The noise is sampled
//! exactly ([`super::sampler`]); query values and sensitivities are
//! integers (counts of a fixed-point resolution, see
//! [`super::Resolution`]).

use num_bigint::BigUint;

use super::accountant::{Charge, PrivacyAccountant, PrivacyCost};
use super::convert::rho_units_for;
use super::param::{Delta, EPSILON_SCALE, Epsilon, Rho};
use super::sampler::{
    bernoulli_exp_ratio, discrete_gaussian_ratio, discrete_laplace_ratio, fair_coin, uniform_index,
};
use crate::error::{CryptoError, Result};
use crate::rand::SecureRandom;

/// Largest number of candidates of the exponential mechanism.
pub const MAX_CANDIDATES: usize = 1 << 20;

fn check_charge(charge: &Charge, cost: PrivacyCost) -> Result<()> {
    if charge.cost() == cost {
        Ok(())
    } else {
        Err(CryptoError::malformed(
            "differential-privacy release",
            format!(
                "the charge ({}) does not pay for this mechanism ({cost})",
                charge.cost()
            ),
        ))
    }
}

fn add_noise(value: i64, noise: i128) -> Result<i64> {
    i128::from(value)
        .checked_add(noise)
        .and_then(|v| i64::try_from(v).ok())
        .ok_or_else(|| CryptoError::limit("noisy value does not fit in 64 bits"))
}

fn positive_epsilon(epsilon: Epsilon) -> Result<()> {
    if epsilon.is_zero() {
        Err(CryptoError::malformed(
            "differential-privacy mechanism",
            "epsilon must be positive",
        ))
    } else {
        Ok(())
    }
}

/// The discrete Laplace (geometric) mechanism: adds noise from
/// `Lap_Z(Δ/ε)`, which gives ε-differential privacy for an integer query
/// whose L1 sensitivity is Δ (Ghosh, Roughgarden and Sundararajan 2012;
/// CKS20 Lemma 29). Applied to a vector, the sensitivity is the L1
/// sensitivity of the whole vector.
///
/// # Example
///
/// ```
/// use legalis_crypto::dp::{Epsilon, LaplaceMechanism, PrivacyAccountant, PrivacyBudget};
/// use legalis_crypto::rand::SystemRandom;
///
/// let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(Epsilon::parse("1")?))?;
/// let laplace = LaplaceMechanism::new(Epsilon::parse("0.5")?, 1)?; // a count
/// let noisy = laplace.release_with(&mut acc, 1234, &mut SystemRandom)?;
/// # let _ = noisy;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LaplaceMechanism {
    epsilon: Epsilon,
    sensitivity: u64,
}

impl LaplaceMechanism {
    /// ε and the L1 sensitivity Δ (in units of the query).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for ε = 0 or Δ = 0.
    pub fn new(epsilon: Epsilon, l1_sensitivity: u64) -> Result<Self> {
        positive_epsilon(epsilon)?;
        if l1_sensitivity == 0 {
            return Err(CryptoError::malformed(
                "Laplace mechanism",
                "the sensitivity must be positive",
            ));
        }
        Ok(Self {
            epsilon,
            sensitivity: l1_sensitivity,
        })
    }

    /// The cost of one release.
    #[must_use]
    pub const fn cost(&self) -> PrivacyCost {
        PrivacyCost::Pure {
            epsilon: self.epsilon,
        }
    }

    fn noise(&self, rng: &mut dyn SecureRandom) -> Result<i128> {
        // scale = Δ/ε = Δ·10^18 / ε_units.
        let num = BigUint::from(self.sensitivity) * BigUint::from(EPSILON_SCALE);
        let den = BigUint::from(self.epsilon.units());
        discrete_laplace_ratio(rng, &num, &den)
    }

    /// Releases `value` plus noise, against a charge of [`Self::cost`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a charge of another cost;
    /// [`CryptoError::RandomnessUnavailable`];
    /// [`CryptoError::LimitExceeded`] if the noisy value leaves `i64`.
    pub fn release(&self, charge: Charge, value: i64, rng: &mut dyn SecureRandom) -> Result<i64> {
        check_charge(&charge, self.cost())?;
        add_noise(value, self.noise(rng)?)
    }

    /// Releases a vector, adding independent noise to every coordinate;
    /// the sensitivity given to [`Self::new`] must be the L1 sensitivity
    /// of the whole vector.
    ///
    /// # Errors
    ///
    /// As for [`Self::release`].
    pub fn release_vector(
        &self,
        charge: Charge,
        values: &[i64],
        rng: &mut dyn SecureRandom,
    ) -> Result<Vec<i64>> {
        check_charge(&charge, self.cost())?;
        values
            .iter()
            .map(|&v| add_noise(v, self.noise(rng)?))
            .collect()
    }

    /// Charges `accountant` and releases `value`.
    ///
    /// # Errors
    ///
    /// The accountant's errors ([`CryptoError::BudgetExhausted`]) before
    /// anything is sampled; then as for [`Self::release`].
    pub fn release_with(
        &self,
        accountant: &mut PrivacyAccountant,
        value: i64,
        rng: &mut dyn SecureRandom,
    ) -> Result<i64> {
        let charge = accountant.charge(self.cost())?;
        self.release(charge, value, rng)
    }
}

/// The discrete Gaussian mechanism: adds noise from `N_Z(0, σ²)` with
/// `σ² = Δ₂²/(2ρ)`, which gives ρ-zCDP for an integer query (scalar or
/// vector) whose squared L2 sensitivity is Δ₂² (CKS20 Theorems 4 and 14).
///
/// Built from ρ ([`Self::zcdp`]) its cost is ρ-zCDP. Built for a target
/// (ε, δ) ([`Self::approximate`]) the ρ is the largest whose conversion
/// ρ + 2√(ρ ln(1/δ)) does not exceed ε (rounded down), and its cost is
/// (ε, δ).
///
/// # Example
///
/// ```
/// use legalis_crypto::dp::{GaussianMechanism, PrivacyAccountant, PrivacyBudget, Rho};
/// use legalis_crypto::rand::SystemRandom;
///
/// let mut acc = PrivacyAccountant::new(PrivacyBudget::zcdp(Rho::parse("0.5")?))?;
/// let g = GaussianMechanism::zcdp(Rho::parse("0.125")?, 1)?; // sigma^2 = 4
/// let noisy = g.release_with(&mut acc, 1000, &mut SystemRandom)?;
/// # let _ = noisy;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GaussianMechanism {
    cost: PrivacyCost,
    rho_units: u128,
    l2_sensitivity_squared: u128,
}

impl GaussianMechanism {
    /// ρ-zCDP for squared L2 sensitivity Δ₂².
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for ρ = 0 or Δ₂² = 0.
    pub fn zcdp(rho: Rho, l2_sensitivity_squared: u128) -> Result<Self> {
        Self::build(
            PrivacyCost::Zcdp { rho },
            rho.units(),
            l2_sensitivity_squared,
        )
    }

    /// Calibrated for (ε, δ), δ > 0.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for ε = 0, δ = 0, Δ₂² = 0, or a target
    /// so small that no ρ on the grid satisfies it.
    pub fn approximate(
        epsilon: Epsilon,
        delta: Delta,
        l2_sensitivity_squared: u128,
    ) -> Result<Self> {
        positive_epsilon(epsilon)?;
        let rho = rho_units_for(epsilon, delta)?;
        Self::build(
            PrivacyCost::Approximate { epsilon, delta },
            rho,
            l2_sensitivity_squared,
        )
    }

    fn build(cost: PrivacyCost, rho_units: u128, l2_sensitivity_squared: u128) -> Result<Self> {
        if rho_units == 0 || l2_sensitivity_squared == 0 {
            return Err(CryptoError::malformed(
                "Gaussian mechanism",
                "rho and the sensitivity must be positive",
            ));
        }
        Ok(Self {
            cost,
            rho_units,
            l2_sensitivity_squared,
        })
    }

    /// The cost of one release.
    #[must_use]
    pub const fn cost(&self) -> PrivacyCost {
        self.cost
    }

    /// The ρ that calibrates the noise (for [`Self::approximate`], the
    /// rounded-down conversion).
    #[must_use]
    pub fn rho(&self) -> Rho {
        Rho::from_units(self.rho_units).unwrap_or(Rho::ZERO)
    }

    /// σ² as an exact fraction `(numerator, denominator)`:
    /// `Δ₂²·10¹⁸ / (2·ρ_units)`.
    #[must_use]
    pub fn sigma_squared(&self) -> (u128, u128) {
        // Both fit: the numerator is reported as a saturated value only if
        // Δ₂² exceeds 3.4·10²⁰, far beyond any sensible query.
        (
            self.l2_sensitivity_squared.saturating_mul(EPSILON_SCALE),
            self.rho_units.saturating_mul(2),
        )
    }

    fn noise(&self, rng: &mut dyn SecureRandom) -> Result<i128> {
        let num = BigUint::from(self.l2_sensitivity_squared) * BigUint::from(EPSILON_SCALE);
        let den = BigUint::from(self.rho_units) * 2u8;
        discrete_gaussian_ratio(rng, &num, &den)
    }

    /// Releases `value` plus noise, against a charge of [`Self::cost`].
    ///
    /// # Errors
    ///
    /// As for [`LaplaceMechanism::release`].
    pub fn release(&self, charge: Charge, value: i64, rng: &mut dyn SecureRandom) -> Result<i64> {
        check_charge(&charge, self.cost)?;
        add_noise(value, self.noise(rng)?)
    }

    /// Releases a vector with independent noise on every coordinate (the
    /// sensitivity is the squared L2 sensitivity of the whole vector).
    ///
    /// # Errors
    ///
    /// As for [`LaplaceMechanism::release`].
    pub fn release_vector(
        &self,
        charge: Charge,
        values: &[i64],
        rng: &mut dyn SecureRandom,
    ) -> Result<Vec<i64>> {
        check_charge(&charge, self.cost)?;
        values
            .iter()
            .map(|&v| add_noise(v, self.noise(rng)?))
            .collect()
    }

    /// Charges `accountant` and releases `value`.
    ///
    /// # Errors
    ///
    /// As for [`LaplaceMechanism::release_with`].
    pub fn release_with(
        &self,
        accountant: &mut PrivacyAccountant,
        value: i64,
        rng: &mut dyn SecureRandom,
    ) -> Result<i64> {
        let charge = accountant.charge(self.cost)?;
        self.release(charge, value, rng)
    }
}

/// Randomised response for one boolean per person (Warner 1965): the true
/// answer with probability `e^ε/(1 + e^ε)`, the opposite otherwise; ε-DP.
///
/// Sampled exactly without computing `e^ε`: draw a fair coin; on heads
/// keep the answer; on tails draw `C ~ Bernoulli(e^−ε)`: `C = 1` flips the
/// answer, `C = 0` starts again. The flip probability is then
/// `(e^−ε/2) / (1/2 + e^−ε/2) = 1/(1 + e^ε)`.
///
/// # Example
///
/// ```
/// use legalis_crypto::dp::{Epsilon, PrivacyAccountant, PrivacyBudget, RandomizedResponse};
/// use legalis_crypto::rand::SystemRandom;
///
/// let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(Epsilon::parse("1")?))?;
/// let rr = RandomizedResponse::new(Epsilon::parse("1")?)?;
/// let answer = rr.release(acc.charge(rr.cost())?, true, &mut SystemRandom)?;
/// # let _ = answer;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RandomizedResponse {
    epsilon: Epsilon,
}

impl RandomizedResponse {
    /// Randomised response with parameter ε.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for ε = 0.
    pub fn new(epsilon: Epsilon) -> Result<Self> {
        positive_epsilon(epsilon)?;
        Ok(Self { epsilon })
    }

    /// The cost of one release.
    #[must_use]
    pub const fn cost(&self) -> PrivacyCost {
        PrivacyCost::Pure {
            epsilon: self.epsilon,
        }
    }

    /// Releases a randomised `answer`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a charge of another cost;
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn release(
        &self,
        charge: Charge,
        answer: bool,
        rng: &mut dyn SecureRandom,
    ) -> Result<bool> {
        check_charge(&charge, self.cost())?;
        let n = BigUint::from(self.epsilon.units());
        let d = BigUint::from(EPSILON_SCALE);
        loop {
            if !fair_coin(rng)? {
                return Ok(answer);
            }
            if bernoulli_exp_ratio(rng, &n, &d)? {
                return Ok(!answer);
            }
        }
    }
}

/// The exponential mechanism by permute-and-flip (McKenna and Sheldon,
/// "Permute-and-Flip: A new mechanism for differentially private
/// selection", NeurIPS 2020): visit the candidates in a uniformly random
/// order and accept candidate `r` with probability
/// `exp(−ε(q* − q_r)/(2Δ))` (`exp(−ε(q* − q_r)/Δ)` for a monotone
/// quality), where `q*` is the best score. ε-DP, and never worse in
/// expected quality than the classic exponential mechanism.
///
/// Chosen because it needs no exponentials of real numbers: every
/// acceptance is an exact Bernoulli(exp(−γ)) with rational γ, and the
/// permutation is exact Fisher–Yates; there is no floating point and so no
/// precision attack. Scores are integers; Δ is the sensitivity of every
/// score.
///
/// # Example
///
/// ```
/// use legalis_crypto::dp::{Epsilon, PermuteAndFlip, PrivacyAccountant, PrivacyBudget};
/// use legalis_crypto::rand::SystemRandom;
///
/// let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(Epsilon::parse("1")?))?;
/// let pf = PermuteAndFlip::new(Epsilon::parse("1")?, 1, false)?;
/// let votes = [10, 250, 40]; // counts per option
/// let winner = pf.select(acc.charge(pf.cost())?, &votes, &mut SystemRandom)?;
/// assert!(winner < 3);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermuteAndFlip {
    epsilon: Epsilon,
    sensitivity: u64,
    monotone: bool,
}

impl PermuteAndFlip {
    /// ε, the score sensitivity Δ, and whether the quality is monotone
    /// (adding a record never decreases any score, as for counts).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for ε = 0 or Δ = 0.
    pub fn new(epsilon: Epsilon, sensitivity: u64, monotone: bool) -> Result<Self> {
        positive_epsilon(epsilon)?;
        if sensitivity == 0 {
            return Err(CryptoError::malformed(
                "permute-and-flip",
                "the sensitivity must be positive",
            ));
        }
        Ok(Self {
            epsilon,
            sensitivity,
            monotone,
        })
    }

    /// The cost of one selection.
    #[must_use]
    pub const fn cost(&self) -> PrivacyCost {
        PrivacyCost::Pure {
            epsilon: self.epsilon,
        }
    }

    /// Selects the index of one candidate.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for no candidates or a charge of another
    /// cost; [`CryptoError::LimitExceeded`] above [`MAX_CANDIDATES`];
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn select(
        &self,
        charge: Charge,
        scores: &[i64],
        rng: &mut dyn SecureRandom,
    ) -> Result<usize> {
        check_charge(&charge, self.cost())?;
        if scores.is_empty() {
            return Err(CryptoError::malformed("permute-and-flip", "no candidates"));
        }
        if scores.len() > MAX_CANDIDATES {
            return Err(CryptoError::limit("permute-and-flip candidates"));
        }
        let best = scores.iter().copied().max().unwrap_or(0);
        // γ_r = ε(q* − q_r)/(cΔ) = ε_units·(q* − q_r) / (10^18·c·Δ).
        let factor: u8 = if self.monotone { 1 } else { 2 };
        let den = BigUint::from(EPSILON_SCALE) * BigUint::from(self.sensitivity) * factor;
        let eps = BigUint::from(self.epsilon.units());
        let mut order: Vec<usize> = (0..scores.len()).collect();
        // Fisher–Yates with exact uniform indices.
        for i in (1..order.len()).rev() {
            let j = uniform_index(rng, i + 1)?;
            order.swap(i, j);
        }
        loop {
            for &r in &order {
                let gap =
                    u128::try_from(i128::from(best) - i128::from(scores[r])).map_err(|_| {
                        CryptoError::Internal {
                            context: "permute-and-flip gap",
                        }
                    })?;
                let num = &eps * BigUint::from(gap);
                if bernoulli_exp_ratio(rng, &num, &den)? {
                    return Ok(r);
                }
            }
            // Unreachable in exact arithmetic: the best candidate is
            // accepted with probability 1 (γ = 0). Kept as a loop rather
            // than an error so that no outcome is fabricated.
        }
    }
}

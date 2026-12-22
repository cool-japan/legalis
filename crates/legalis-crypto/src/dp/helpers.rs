//! Ready-made releases: noisy count, sum, mean and histogram with
//! clamping, and L2 clipping with Gaussian noise for vectors (the
//! mechanism of differentially private federated learning).
//!
//! Each helper derives the sensitivity from the clamping bounds and the
//! [`Neighbouring`] relation, charges the accountant first, and releases
//! only after the charge succeeded.

use num_bigint::BigUint;

use super::accountant::{PrivacyAccountant, PrivacyCost};
use super::mechanism::{GaussianMechanism, LaplaceMechanism};
use super::param::{Delta, Epsilon, Rho};
use super::sampler::integer_square_root;
use crate::error::{CryptoError, Result};
use crate::rand::SecureRandom;

/// Largest vector dimension accepted by the vector helpers.
pub const MAX_DIMENSION: usize = 1 << 24;

/// Which datasets count as neighbours. The guarantee of a release is for
/// this relation only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Neighbouring {
    /// One record added or removed (unbounded differential privacy).
    AddRemove,
    /// One record replaced by another (bounded differential privacy).
    Replace,
}

/// The noise of a helper release and, with it, its privacy cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Noise {
    /// Discrete Laplace noise, pure ε.
    Laplace(Epsilon),
    /// Discrete Gaussian noise, ρ-zCDP.
    GaussianZcdp(Rho),
    /// Discrete Gaussian noise calibrated for (ε, δ).
    GaussianApproximate(Epsilon, Delta),
}

impl Noise {
    /// This noise with half the privacy parameters (each rounded down to
    /// the grid), for releases made of two parts.
    fn halved(self) -> Result<Self> {
        Ok(match self {
            Self::Laplace(e) => Self::Laplace(Epsilon::from_units(e.units() / 2)?),
            Self::GaussianZcdp(r) => Self::GaussianZcdp(Rho::from_units(r.units() / 2)?),
            Self::GaussianApproximate(e, d) => Self::GaussianApproximate(
                Epsilon::from_units(e.units() / 2)?,
                Delta::from_units(d.units() / 2)?,
            ),
        })
    }
}

/// A release mechanism for one helper call: the noise, the L1 sensitivity
/// (for Laplace) and the squared L2 sensitivity (for Gaussian).
enum Mechanism {
    Laplace(LaplaceMechanism),
    Gaussian(GaussianMechanism),
}

impl Mechanism {
    fn new(noise: Noise, l1: u64, l2_squared: u128) -> Result<Self> {
        Ok(match noise {
            Noise::Laplace(e) => Self::Laplace(LaplaceMechanism::new(e, l1)?),
            Noise::GaussianZcdp(r) => Self::Gaussian(GaussianMechanism::zcdp(r, l2_squared)?),
            Noise::GaussianApproximate(e, d) => {
                Self::Gaussian(GaussianMechanism::approximate(e, d, l2_squared)?)
            }
        })
    }

    fn cost(&self) -> PrivacyCost {
        match self {
            Self::Laplace(m) => m.cost(),
            Self::Gaussian(m) => m.cost(),
        }
    }

    fn release_vector(
        &self,
        charge: super::Charge,
        values: &[i64],
        rng: &mut dyn SecureRandom,
    ) -> Result<Vec<i64>> {
        match self {
            Self::Laplace(m) => m.release_vector(charge, values, rng),
            Self::Gaussian(m) => m.release_vector(charge, values, rng),
        }
    }

    fn release(
        &self,
        charge: super::Charge,
        value: i64,
        rng: &mut dyn SecureRandom,
    ) -> Result<i64> {
        match self {
            Self::Laplace(m) => m.release(charge, value, rng),
            Self::Gaussian(m) => m.release(charge, value, rng),
        }
    }
}

/// Clamping bounds `[lower, upper]` for a sum or a mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Bounds {
    lower: i64,
    upper: i64,
}

impl Bounds {
    /// `[lower, upper]`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `lower > upper`.
    pub fn new(lower: i64, upper: i64) -> Result<Self> {
        if lower > upper {
            return Err(CryptoError::malformed(
                "clamping bounds",
                "lower bound above upper bound",
            ));
        }
        Ok(Self { lower, upper })
    }

    /// The lower bound.
    #[must_use]
    pub const fn lower(&self) -> i64 {
        self.lower
    }

    /// The upper bound.
    #[must_use]
    pub const fn upper(&self) -> i64 {
        self.upper
    }

    /// `value` clamped into the bounds.
    #[must_use]
    pub fn clamp(&self, value: i64) -> i64 {
        value.clamp(self.lower, self.upper)
    }

    /// The sensitivity of a clamped sum: `max(|lower|, |upper|)` under
    /// add/remove, `upper − lower` under replacement.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when it is zero (both bounds zero);
    /// [`CryptoError::LimitExceeded`] when it exceeds `u64`.
    pub fn sum_sensitivity(&self, neighbouring: Neighbouring) -> Result<u64> {
        let s = match neighbouring {
            Neighbouring::AddRemove => {
                u128::from(self.lower.unsigned_abs()).max(u128::from(self.upper.unsigned_abs()))
            }
            Neighbouring::Replace => {
                u128::try_from(i128::from(self.upper) - i128::from(self.lower)).unwrap_or(0)
            }
        };
        if s == 0 {
            return Err(CryptoError::malformed(
                "clamping bounds",
                "a sum over constant values has no sensitivity: nothing to protect",
            ));
        }
        u64::try_from(s).map_err(|_| CryptoError::limit("sum sensitivity"))
    }
}

/// A noisy count of records: sensitivity 1 under both relations (one
/// record changes the count by at most 1).
///
/// # Errors
///
/// The accountant's errors before sampling; then
/// [`CryptoError::RandomnessUnavailable`] or
/// [`CryptoError::LimitExceeded`].
///
/// # Example
///
/// ```
/// use legalis_crypto::dp::{noisy_count, Epsilon, Neighbouring, Noise, PrivacyAccountant, PrivacyBudget};
/// use legalis_crypto::rand::SystemRandom;
///
/// let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(Epsilon::parse("1")?))?;
/// let n = noisy_count(&mut acc, Noise::Laplace(Epsilon::parse("0.5")?),
///     Neighbouring::AddRemove, 4200, &mut SystemRandom)?;
/// # let _ = n;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub fn noisy_count(
    accountant: &mut PrivacyAccountant,
    noise: Noise,
    neighbouring: Neighbouring,
    count: u64,
    rng: &mut dyn SecureRandom,
) -> Result<i64> {
    let _ = neighbouring;
    let value = i64::try_from(count).map_err(|_| CryptoError::limit("count above i64"))?;
    let m = Mechanism::new(noise, 1, 1)?;
    let charge = accountant.charge(m.cost())?;
    m.release(charge, value, rng)
}

fn clamped_sum(values: &[i64], bounds: Bounds) -> Result<i64> {
    let total: i128 = values.iter().map(|&v| i128::from(bounds.clamp(v))).sum();
    i64::try_from(total).map_err(|_| CryptoError::limit("clamped sum above i64"))
}

/// A noisy sum of `values`, each clamped into `bounds` first.
///
/// # Errors
///
/// As for [`noisy_count`], plus [`Bounds::sum_sensitivity`]'s.
pub fn noisy_sum(
    accountant: &mut PrivacyAccountant,
    noise: Noise,
    neighbouring: Neighbouring,
    values: &[i64],
    bounds: Bounds,
    rng: &mut dyn SecureRandom,
) -> Result<i64> {
    let s = bounds.sum_sensitivity(neighbouring)?;
    let m = Mechanism::new(noise, s, u128::from(s) * u128::from(s))?;
    let sum = clamped_sum(values, bounds)?;
    let charge = accountant.charge(m.cost())?;
    m.release(charge, sum, rng)
}

/// A noisy mean: the noisy clamped sum and the noisy count released
/// separately and divided (post-processing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoisyMean {
    sum: i64,
    count: i64,
    bounds: Bounds,
}

impl NoisyMean {
    /// The noisy sum, in units.
    #[must_use]
    pub const fn noisy_sum(&self) -> i64 {
        self.sum
    }

    /// The noisy count.
    #[must_use]
    pub const fn noisy_count(&self) -> i64 {
        self.count
    }

    /// `sum / max(count, 1)`, clamped into the bounds, in units. Computed
    /// from the released values only.
    #[must_use]
    pub fn mean(&self) -> f64 {
        #[allow(clippy::cast_precision_loss)]
        let raw = self.sum as f64 / self.count.max(1) as f64;
        #[allow(clippy::cast_precision_loss)]
        let clamped = raw.clamp(self.bounds.lower as f64, self.bounds.upper as f64);
        clamped
    }
}

/// A noisy mean of `values` clamped into `bounds`. `noise` is the total:
/// the sum and the count each use half of its parameters, and both
/// charges are made together (all or nothing).
///
/// # Errors
///
/// As for [`noisy_sum`].
pub fn noisy_mean(
    accountant: &mut PrivacyAccountant,
    noise: Noise,
    neighbouring: Neighbouring,
    values: &[i64],
    bounds: Bounds,
    rng: &mut dyn SecureRandom,
) -> Result<NoisyMean> {
    let half = noise.halved()?;
    let s = bounds.sum_sensitivity(neighbouring)?;
    let sum_m = Mechanism::new(half, s, u128::from(s) * u128::from(s))?;
    let count_m = Mechanism::new(half, 1, 1)?;
    let sum = clamped_sum(values, bounds)?;
    let count = i64::try_from(values.len()).map_err(|_| CryptoError::limit("count above i64"))?;
    let mut charges = accountant
        .charge_all(&[sum_m.cost(), count_m.cost()])?
        .into_iter();
    let (Some(c1), Some(c2)) = (charges.next(), charges.next()) else {
        return Err(CryptoError::Internal {
            context: "noisy mean charges",
        });
    };
    Ok(NoisyMean {
        sum: sum_m.release(c1, sum, rng)?,
        count: count_m.release(c2, count, rng)?,
        bounds,
    })
}

/// A noisy histogram of already-binned counts. Each record falls in one
/// bin, so the L1 sensitivity is 1 under add/remove and 2 under
/// replacement (squared L2: 1 and 2); one charge covers all bins.
///
/// # Errors
///
/// As for [`noisy_count`]; [`CryptoError::LimitExceeded`] above
/// [`MAX_DIMENSION`] bins.
pub fn noisy_histogram(
    accountant: &mut PrivacyAccountant,
    noise: Noise,
    neighbouring: Neighbouring,
    counts: &[u64],
    rng: &mut dyn SecureRandom,
) -> Result<Vec<i64>> {
    if counts.len() > MAX_DIMENSION {
        return Err(CryptoError::limit("histogram bins"));
    }
    let (l1, l2) = match neighbouring {
        Neighbouring::AddRemove => (1, 1),
        Neighbouring::Replace => (2, 2),
    };
    let values = counts
        .iter()
        .map(|&c| i64::try_from(c).map_err(|_| CryptoError::limit("count above i64")))
        .collect::<Result<Vec<_>>>()?;
    let m = Mechanism::new(noise, l1, l2)?;
    let charge = accountant.charge(m.cost())?;
    m.release_vector(charge, &values, rng)
}

/// Scales `values` down so that its Euclidean norm is at most `bound`
/// (in the same units), exactly: if `‖v‖ > bound`, every coordinate
/// becomes `⌊|v_j|·bound / ⌈‖v‖⌉⌋` with its sign, which is at most the
/// real scaled value, so the result's norm never exceeds `bound`.
///
/// # Errors
///
/// [`CryptoError::LimitExceeded`] above [`MAX_DIMENSION`] coordinates.
///
/// # Example
///
/// ```
/// use legalis_crypto::dp::clip_l2;
/// assert_eq!(clip_l2(&[300, -400], 50)?, vec![30, -40]);
/// assert_eq!(clip_l2(&[3, 4], 50)?, vec![3, 4]);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub fn clip_l2(values: &[i64], bound: u64) -> Result<Vec<i64>> {
    if values.len() > MAX_DIMENSION {
        return Err(CryptoError::limit("vector dimension"));
    }
    let norm_squared: BigUint = values
        .iter()
        .map(|&v| {
            let m = BigUint::from(v.unsigned_abs());
            &m * &m
        })
        .sum();
    let bound_big = BigUint::from(bound);
    if norm_squared <= &bound_big * &bound_big {
        return Ok(values.to_vec());
    }
    let mut norm = integer_square_root(&norm_squared);
    if &norm * &norm < norm_squared {
        norm += 1u8;
    }
    values
        .iter()
        .map(|&v| {
            let scaled = BigUint::from(v.unsigned_abs()) * &bound_big / &norm;
            let m = i64::try_from(&scaled).map_err(|_| CryptoError::Internal {
                context: "clipped coordinate",
            })?;
            Ok(if v < 0 { -m } else { m })
        })
        .collect()
}

/// The sum of per-contributor vectors, each clipped to L2 norm
/// `l2_bound` with [`clip_l2`], plus discrete Gaussian noise: the
/// Gaussian mechanism of DP federated averaging (McMahan et al. 2018). The
/// squared L2 sensitivity is `l2_bound²` under add/remove and
/// `4·l2_bound²` under replacement. Laplace noise is refused (its L1
/// sensitivity would grow with the dimension).
///
/// # Errors
///
/// [`CryptoError::Unsupported`] for [`Noise::Laplace`];
/// [`CryptoError::Malformed`] for vectors of different lengths or a zero
/// bound; [`CryptoError::LimitExceeded`] when the squared sensitivity does
/// not fit 128 bits (`l2_bound >= 2^63` under [`Neighbouring::Replace`]),
/// before anything is charged; otherwise as for [`noisy_count`].
///
/// # Example
///
/// ```
/// use legalis_crypto::dp::{noisy_clipped_sum, Neighbouring, Noise, PrivacyAccountant, PrivacyBudget, Rho};
/// use legalis_crypto::rand::SystemRandom;
///
/// let mut acc = PrivacyAccountant::new(PrivacyBudget::zcdp(Rho::parse("1")?))?;
/// let updates = vec![vec![100, -20, 5], vec![-3, 40, 7]];
/// let noisy = noisy_clipped_sum(&mut acc, Noise::GaussianZcdp(Rho::parse("0.5")?),
///     Neighbouring::AddRemove, &updates, 50, &mut SystemRandom)?;
/// assert_eq!(noisy.len(), 3);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub fn noisy_clipped_sum(
    accountant: &mut PrivacyAccountant,
    noise: Noise,
    neighbouring: Neighbouring,
    vectors: &[Vec<i64>],
    l2_bound: u64,
    rng: &mut dyn SecureRandom,
) -> Result<Vec<i64>> {
    if matches!(noise, Noise::Laplace(_)) {
        return Err(CryptoError::unsupported(
            "Laplace noise for an L2-clipped vector sum (use Gaussian noise)",
        ));
    }
    if l2_bound == 0 {
        return Err(CryptoError::malformed("clipping bound", "must be positive"));
    }
    let dim = vectors.first().map_or(0, Vec::len);
    if vectors.iter().any(|v| v.len() != dim) {
        return Err(CryptoError::malformed(
            "vector sum",
            "all vectors must have the same length",
        ));
    }
    let mut sum = vec![0i128; dim];
    for v in vectors {
        for (acc, x) in sum.iter_mut().zip(clip_l2(v, l2_bound)?) {
            *acc += i128::from(x);
        }
    }
    let sum = sum
        .into_iter()
        .map(|s| i64::try_from(s).map_err(|_| CryptoError::limit("vector sum above i64")))
        .collect::<Result<Vec<_>>>()?;
    // (2^64 - 1)^2 < 2^128, so the square itself cannot overflow; the
    // replace-one factor 4 can, and must be refused rather than wrapped (a
    // wrapped sensitivity would calibrate too little noise).
    let b2 = u128::from(l2_bound)
        .checked_mul(u128::from(l2_bound))
        .ok_or_else(|| CryptoError::limit("clipping bound too large"))?;
    let l2_squared = match neighbouring {
        Neighbouring::AddRemove => b2,
        Neighbouring::Replace => b2.checked_mul(4).ok_or_else(|| {
            CryptoError::limit(
                "clipping bound too large for replace-one neighbouring (2^63 or more)",
            )
        })?,
    };
    let m = Mechanism::new(noise, 1, l2_squared)?;
    let charge = accountant.charge(m.cost())?;
    m.release_vector(charge, &sum, rng)
}

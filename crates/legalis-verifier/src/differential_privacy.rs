//! Differentially private statistics of a set of statutes, on the exact
//! mechanisms of [`legalis_crypto::dp`].
//!
//! # What is released
//!
//! Three statistics, each with its own Laplace release of one third of the
//! privacy parameter ε (basic composition: the three releases together are
//! ε-differentially private, Dwork and Roth, *The Algorithmic Foundations of
//! Differential Privacy*, 2014, Theorem 3.16):
//!
//! | Release | True value | L1 sensitivity |
//! |---|---|---|
//! | count | number of statutes | 1 |
//! | complexity sum | Σ min(preconditions, `max_complexity`) | `max_complexity` |
//! | error sum | number of statutes that fail verification | 1 |
//!
//! for neighbouring sets that differ by one statute added or removed
//! (`Neighbouring::AddRemove`). The noise is exact discrete Laplace noise
//! (Canonne, Kamath and Steinke 2020) with scale Δ/(ε/3), so its variance is
//! `2·e^(−1/t) / (1 − e^(−1/t))²` with `t = Δ/(ε/3)` (close to `2t²` for
//! large `t`). The average complexity and the error rate are the noisy sums
//! divided by the noisy count (at least 1) and clamped to their ranges:
//! post-processing, which costs no privacy but is not unbiased.
//!
//! The complexity of a statute is its number of top-level preconditions,
//! clamped to `max_complexity` ([`DEFAULT_MAX_COMPLEXITY`] unless the caller
//! chooses another bound); without the clamp one statute could move the sum
//! without limit and no finite noise would protect it.
//!
//! # Budgets
//!
//! [`differential_private_analysis_with_accountant`] charges the caller's
//! [`PrivacyAccountant`], all three releases together or none of them, so
//! repeated analyses of one data set are composed and an exhausted budget is
//! refused. [`differential_private_analysis_with_rng`] and the 0.1.6 entry
//! point [`differential_private_analysis`](crate::differential_private_analysis)
//! start a fresh accountant for each call: separate calls on the same data
//! are **not** composed. The δ of the verifier's `PrivacyBudget` is not used
//! (the releases are pure ε) and the result reports δ = 0.

use crate::error::VerifierError;
use crate::{PrivacyBudget, PrivateAggregation, StatuteVerifier};
use legalis_core::Statute;
use legalis_crypto::dp::{Epsilon, LaplaceMechanism, PrivacyAccountant, PrivacyBudget as DpBudget};
use legalis_crypto::rand::SecureRandom;

/// The default bound on the complexity (top-level preconditions) of one
/// statute: larger values are clamped to it.
pub const DEFAULT_MAX_COMPLEXITY: u32 = 32;

/// The number of releases one analysis makes (the share of ε each gets).
pub const RELEASES_PER_ANALYSIS: u128 = 3;

/// One analysis with a fresh accountant whose budget is `privacy_budget`'s
/// ε, drawing the noise from `rng` (see the [module documentation](self)).
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] for an ε that is NaN, infinite, negative
/// or zero, or too small to split into three positive parts;
/// [`VerifierError::Crypto`] when the random source fails.
pub fn differential_private_analysis_with_rng(
    statutes: &[Statute],
    privacy_budget: PrivacyBudget,
    rng: &mut dyn SecureRandom,
) -> Result<PrivateAggregation, VerifierError> {
    let epsilon = Epsilon::from_f64(privacy_budget.epsilon).map_err(|e| {
        VerifierError::invalid_input(format!("epsilon {}: {e}", privacy_budget.epsilon))
    })?;
    let mut accountant = PrivacyAccountant::new(DpBudget::pure(epsilon))
        .map_err(|e| VerifierError::invalid_input(format!("privacy budget: {e}")))?;
    differential_private_analysis_with_accountant(
        statutes,
        &mut accountant,
        epsilon,
        DEFAULT_MAX_COMPLEXITY,
        rng,
    )
}

/// One analysis that spends `epsilon` (one third per release) from
/// `accountant`, with complexities clamped to `max_complexity` (see the
/// [module documentation](self)). The result's `privacy_budget` is the ε
/// actually charged and δ = 0.
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] when `epsilon / 3` rounds to zero or
/// `max_complexity` is zero; [`VerifierError::Crypto`] when the accountant
/// refuses the charge (the budget is exhausted: nothing is charged or
/// released) or the random source fails.
pub fn differential_private_analysis_with_accountant(
    statutes: &[Statute],
    accountant: &mut PrivacyAccountant,
    epsilon: Epsilon,
    max_complexity: u32,
    rng: &mut dyn SecureRandom,
) -> Result<PrivateAggregation, VerifierError> {
    let share = Epsilon::from_units(epsilon.units() / RELEASES_PER_ANALYSIS)?;
    if share.is_zero() {
        return Err(VerifierError::invalid_input(format!(
            "epsilon {epsilon} cannot be split into {RELEASES_PER_ANALYSIS} positive parts"
        )));
    }
    if max_complexity == 0 {
        return Err(VerifierError::invalid_input(
            "the complexity bound must be positive",
        ));
    }
    let count_mechanism = LaplaceMechanism::new(share, 1)?;
    let complexity_mechanism = LaplaceMechanism::new(share, u64::from(max_complexity))?;
    let error_mechanism = LaplaceMechanism::new(share, 1)?;

    let verifier = StatuteVerifier::new();
    let mut complexity_sum: i64 = 0;
    let mut error_sum: i64 = 0;
    for statute in statutes {
        let complexity = u32::try_from(statute.preconditions.len())
            .unwrap_or(u32::MAX)
            .min(max_complexity);
        complexity_sum = complexity_sum.saturating_add(i64::from(complexity));
        if !verifier.verify(std::slice::from_ref(statute)).passed {
            error_sum = error_sum.saturating_add(1);
        }
    }
    let count = i64::try_from(statutes.len())
        .map_err(|_| VerifierError::invalid_input("more statutes than i64 can count"))?;

    let mut charges = accountant
        .charge_all(&[
            count_mechanism.cost(),
            complexity_mechanism.cost(),
            error_mechanism.cost(),
        ])?
        .into_iter();
    let (Some(c_count), Some(c_complexity), Some(c_error)) =
        (charges.next(), charges.next(), charges.next())
    else {
        return Err(VerifierError::Crypto(
            "the accountant returned fewer charges than requested".to_string(),
        ));
    };
    let noisy_count = count_mechanism.release(c_count, count, rng)?;
    let noisy_complexity = complexity_mechanism.release(c_complexity, complexity_sum, rng)?;
    let noisy_errors = error_mechanism.release(c_error, error_sum, rng)?;

    let denominator = noisy_count.max(1) as f64;
    let spent = Epsilon::from_units(share.units() * RELEASES_PER_ANALYSIS)?;
    Ok(PrivateAggregation {
        count: noisy_count.max(0) as f64,
        avg_complexity: (noisy_complexity as f64 / denominator)
            .clamp(0.0, f64::from(max_complexity)),
        error_rate: (noisy_errors as f64 / denominator).clamp(0.0, 1.0),
        privacy_budget: PrivacyBudget::new(spent.to_f64(), 0.0),
    })
}

/// The 0.1.6 entry point's behaviour: one analysis with a fresh accountant
/// and the system CSPRNG; on an error (an invalid ε) every statistic is NaN.
pub(crate) fn analysis_or_nan(
    statutes: &[Statute],
    privacy_budget: PrivacyBudget,
) -> PrivateAggregation {
    differential_private_analysis_with_rng(
        statutes,
        privacy_budget,
        &mut legalis_crypto::rand::SystemRandom,
    )
    .unwrap_or(PrivateAggregation {
        count: f64::NAN,
        avg_complexity: f64::NAN,
        error_rate: f64::NAN,
        privacy_budget,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::differential_private_analysis;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};
    use legalis_crypto::rand::DeterministicRng;

    fn statutes(n: usize, preconditions: usize) -> Vec<Statute> {
        (0..n)
            .map(|i| {
                let mut s = Statute::new(
                    format!("dp-{i}"),
                    format!("DP {i}"),
                    Effect::new(EffectType::Grant, "Test"),
                );
                for k in 0..preconditions {
                    s = s.with_precondition(Condition::age(
                        ComparisonOp::GreaterOrEqual,
                        u32::try_from(k).unwrap_or(0),
                    ));
                }
                s
            })
            .collect()
    }

    fn rng(seed: u8) -> DeterministicRng {
        DeterministicRng::from_seed([seed; 32])
    }

    fn eps(text: &str) -> Epsilon {
        Epsilon::parse(text).unwrap_or(Epsilon::ZERO)
    }

    fn accountant(total: &str) -> Result<PrivacyAccountant, VerifierError> {
        PrivacyAccountant::new(DpBudget::pure(eps(total)))
            .map_err(|e| VerifierError::Crypto(e.to_string()))
    }

    #[test]
    fn same_seed_gives_same_result() -> Result<(), VerifierError> {
        let s = statutes(3, 1);
        let a = differential_private_analysis_with_rng(&s, PrivacyBudget::moderate(), &mut rng(7))?;
        let b = differential_private_analysis_with_rng(&s, PrivacyBudget::moderate(), &mut rng(7))?;
        assert_eq!(a.count.to_bits(), b.count.to_bits());
        assert_eq!(a.avg_complexity.to_bits(), b.avg_complexity.to_bits());
        assert_eq!(a.error_rate.to_bits(), b.error_rate.to_bits());
        Ok(())
    }

    /// 0.1.6 spent the whole ε on each of the three statistics (3ε in
    /// all). Now one analysis charges exactly ε and a second one against
    /// the same budget is refused without charging anything.
    #[test]
    fn one_analysis_spends_epsilon_and_an_exhausted_budget_is_refused() -> Result<(), VerifierError>
    {
        let s = statutes(5, 2);
        let mut acc = accountant("1.5")?;
        let first =
            differential_private_analysis_with_accountant(&s, &mut acc, eps("1"), 8, &mut rng(1))?;
        assert_eq!(first.privacy_budget.epsilon, 1.0);
        assert_eq!(first.privacy_budget.delta, 0.0);
        let left = acc.remaining();
        let refused =
            differential_private_analysis_with_accountant(&s, &mut acc, eps("1"), 8, &mut rng(2));
        assert!(matches!(refused, Err(VerifierError::Crypto(ref m)) if m.contains("budget")));
        assert_eq!(acc.remaining(), left, "a refused analysis charges nothing");
        differential_private_analysis_with_accountant(&s, &mut acc, eps("0.5"), 8, &mut rng(3))?;
        Ok(())
    }

    #[test]
    fn invalid_privacy_parameters_are_errors() -> Result<(), VerifierError> {
        for epsilon in [f64::NAN, f64::INFINITY, -1.0, 0.0, 1e-18] {
            let result = differential_private_analysis_with_rng(
                &statutes(2, 0),
                PrivacyBudget::new(epsilon, 0.0),
                &mut rng(9),
            );
            assert!(result.is_err(), "{epsilon}");
            let legacy =
                differential_private_analysis(&statutes(2, 0), PrivacyBudget::new(epsilon, 0.0));
            assert!(legacy.count.is_nan(), "{epsilon}");
        }
        let mut acc = accountant("1")?;
        assert!(
            differential_private_analysis_with_accountant(&[], &mut acc, eps("1"), 0, &mut rng(1))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn empty_input_stays_in_range() -> Result<(), VerifierError> {
        let mut r = rng(3);
        for _ in 0..200 {
            let result =
                differential_private_analysis_with_rng(&[], PrivacyBudget::strict(), &mut r)?;
            assert!(result.count >= 0.0);
            assert!(result.avg_complexity >= 0.0);
            assert!(result.avg_complexity <= f64::from(DEFAULT_MAX_COMPLEXITY));
            assert!((0.0..=1.0).contains(&result.error_rate));
        }
        Ok(())
    }

    #[test]
    fn system_random_entry_point_keeps_its_invariants() {
        let result = differential_private_analysis(&statutes(3, 1), PrivacyBudget::moderate());
        assert!(result.count >= 0.0);
        assert!((0.0..=1.0).contains(&result.error_rate));
    }

    fn mean(xs: &[f64]) -> f64 {
        xs.iter().sum::<f64>() / xs.len() as f64
    }

    /// The count is released with discrete Laplace noise of scale
    /// t = 1/(ε/3). With ε = 3, t = 1 and, with q = e^-1 (computed
    /// independently with python3, and checked there by summing the pmf
    /// (1−q)/(1+q)·q^|k|): Var = 2q/(1−q)² = 1.8413471884155848 and the
    /// fourth central moment m4 = 2q(1+10q+q²)/(1−q)⁴ = 22.184703998131457,
    /// so the standard error of the sample variance over n draws is
    /// √((m4 − Var²)/n). Eight statutes keep the clamp at zero out of
    /// reach (P(noise ≤ −9) < 10⁻⁴). The 0.1.6 noise (scale 1/ε = 1/3,
    /// continuous) has variance 2/9 and fails the check.
    #[test]
    fn count_noise_has_the_discrete_laplace_variance_of_a_third_of_epsilon()
    -> Result<(), VerifierError> {
        let s = statutes(8, 0);
        let mut r = rng(42);
        let n = 20_000;
        let mut counts = Vec::with_capacity(n);
        for _ in 0..n {
            let mut acc = accountant("3")?;
            let release =
                differential_private_analysis_with_accountant(&s, &mut acc, eps("3"), 4, &mut r)?;
            counts.push(release.count);
        }
        let m = mean(&counts);
        let var = mean(
            &counts
                .iter()
                .map(|c| (c - 8.0) * (c - 8.0))
                .collect::<Vec<_>>(),
        );
        let expected_var = 1.841_347_188_415_584_8;
        let m4 = 22.184_703_998_131_457;
        let se_var = ((m4 - expected_var * expected_var) / n as f64).sqrt();
        let se_mean = (expected_var / n as f64).sqrt();
        assert!((m - 8.0).abs() < 6.0 * se_mean, "mean {m}");
        assert!(
            (var - expected_var).abs() < 6.0 * se_var,
            "variance {var}, expected {expected_var} ± {se_var}"
        );
        Ok(())
    }

    /// Complexities above the bound count as the bound (0.1.6 averaged the
    /// raw precondition counts, with noise of sensitivity 1 whatever they
    /// were), and the released average never exceeds the bound.
    #[test]
    fn complexity_is_clamped_to_the_bound() -> Result<(), VerifierError> {
        // Statutes with 9 preconditions count as 4.
        let s = statutes(10, 9);
        let mut r = rng(5);
        let n = 300;
        let mut avgs = Vec::with_capacity(n);
        for _ in 0..n {
            let mut acc = accountant("3")?;
            let release =
                differential_private_analysis_with_accountant(&s, &mut acc, eps("3"), 4, &mut r)?;
            assert!(release.avg_complexity <= 4.0);
            avgs.push(release.avg_complexity);
        }
        let m = mean(&avgs);
        // The true average is 4 (not 9); the release is clamped at 4 from
        // above, so the mean lies just below 4.
        assert!(m > 3.0 && m <= 4.0, "mean average complexity {m}");
        Ok(())
    }
}

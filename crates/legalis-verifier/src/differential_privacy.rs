//! Differentially private aggregation with an injectable random source.
//!
//! [`differential_private_analysis`](crate::differential_private_analysis)
//! draws its Laplace noise from the thread RNG. Callers that need
//! reproducible output (tests, audits that must be replayed) use
//! [`differential_private_analysis_with_rng`] and pass a seeded generator.

use crate::{PrivacyBudget, PrivateAggregation, StatuteVerifier};
use legalis_core::Statute;
use rand::{Rng, RngExt};

/// Performs differentially private aggregation analysis, drawing the
/// Laplace noise from `rng`.
///
/// Each released statistic gets independent Laplace noise with scale
/// `1 / privacy_budget.epsilon` (sensitivity 1); the error rate's noise is
/// further divided by the number of statutes. The noisy count and average
/// complexity are clamped at zero and the error rate to `[0, 1]`, so a
/// small true value comes out slightly biased upwards.
///
/// With a seeded generator the result is reproducible for a given `rand`
/// version.
pub fn differential_private_analysis_with_rng<R: Rng + ?Sized>(
    statutes: &[Statute],
    privacy_budget: PrivacyBudget,
    rng: &mut R,
) -> PrivateAggregation {
    let count = statutes.len() as f64;
    let verifier = StatuteVerifier::new();
    let mut total_complexity = 0;
    let mut total_errors = 0;
    for statute in statutes {
        let result = verifier.verify(std::slice::from_ref(statute));
        total_complexity += statute.preconditions.len();
        if !result.passed {
            total_errors += 1;
        }
    }
    let avg_complexity = if count > 0.0 {
        total_complexity as f64 / count
    } else {
        0.0
    };
    let error_rate = if count > 0.0 {
        total_errors as f64 / count
    } else {
        0.0
    };
    let sensitivity = 1.0;
    let scale = sensitivity / privacy_budget.epsilon;
    let count_noise = laplace_noise(rng, scale);
    let complexity_noise = laplace_noise(rng, scale);
    let error_noise = laplace_noise(rng, scale);
    PrivateAggregation {
        count: (count + count_noise).max(0.0),
        avg_complexity: (avg_complexity + complexity_noise).max(0.0),
        error_rate: (error_rate + error_noise / count.max(1.0)).clamp(0.0, 1.0),
        privacy_budget,
    }
}

/// One draw from Laplace(0, `scale`) by inverse transform sampling.
///
/// `u` is uniform on `[-0.5, 0.5)`; the single value `u = -0.5` would give
/// `ln(0)` (an infinite draw) and is redrawn.
pub(crate) fn laplace_noise<R: Rng + ?Sized>(rng: &mut R, scale: f64) -> f64 {
    loop {
        let u: f64 = rng.random::<f64>() - 0.5;
        let tail = 1.0 - 2.0 * u.abs();
        if tail > 0.0 {
            return -scale * u.signum() * tail.ln();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PrivacyBudget, differential_private_analysis};
    use legalis_core::{Effect, EffectType, Statute};
    use rand::SeedableRng;
    use rand::rngs::StdRng;

    fn statutes(n: usize) -> Vec<Statute> {
        (0..n)
            .map(|i| {
                Statute::new(
                    format!("dp-{i}"),
                    format!("DP {i}"),
                    Effect::new(EffectType::Grant, "Test"),
                )
            })
            .collect()
    }

    fn mean(xs: &[f64]) -> f64 {
        xs.iter().sum::<f64>() / xs.len() as f64
    }

    #[test]
    fn same_seed_gives_same_result() {
        let s = statutes(3);
        let a = differential_private_analysis_with_rng(
            &s,
            PrivacyBudget::moderate(),
            &mut StdRng::seed_from_u64(7),
        );
        let b = differential_private_analysis_with_rng(
            &s,
            PrivacyBudget::moderate(),
            &mut StdRng::seed_from_u64(7),
        );
        assert_eq!(a.count.to_bits(), b.count.to_bits());
        assert_eq!(a.avg_complexity.to_bits(), b.avg_complexity.to_bits());
        assert_eq!(a.error_rate.to_bits(), b.error_rate.to_bits());
    }

    #[test]
    fn seeded_result_has_the_documented_properties() {
        let s = statutes(3);
        let result = differential_private_analysis_with_rng(
            &s,
            PrivacyBudget::moderate(),
            &mut StdRng::seed_from_u64(42),
        );
        assert!(result.count.is_finite());
        assert!(result.count >= 0.0);
        assert!(result.avg_complexity >= 0.0);
        assert!((0.0..=1.0).contains(&result.error_rate));
        assert_eq!(result.privacy_budget.epsilon, 1.0);
    }

    #[test]
    fn empty_input_is_never_negative() {
        let mut rng = StdRng::seed_from_u64(3);
        for _ in 0..200 {
            let result =
                differential_private_analysis_with_rng(&[], PrivacyBudget::strict(), &mut rng);
            assert!(result.count >= 0.0);
            assert!(result.avg_complexity >= 0.0);
            assert!((0.0..=1.0).contains(&result.error_rate));
        }
    }

    #[test]
    fn thread_rng_entry_point_keeps_its_invariants() {
        let result = differential_private_analysis(&statutes(3), PrivacyBudget::moderate());
        assert!(result.count >= 0.0);
        assert!((0.0..=1.0).contains(&result.error_rate));
    }

    /// Laplace(0, b): mean 0, E|X| = b, Var X = 2 b^2. Tolerances are at
    /// least five standard errors for 20 000 draws.
    #[test]
    fn laplace_sampler_matches_its_distribution() {
        for (seed, scale) in [(11_u64, 1.0_f64), (12, 10.0), (13, 1.0 / 3.0)] {
            let mut rng = StdRng::seed_from_u64(seed);
            let n = 20_000;
            let xs: Vec<f64> = (0..n).map(|_| laplace_noise(&mut rng, scale)).collect();
            assert!(xs.iter().all(|x| x.is_finite()));
            let m = mean(&xs);
            let mean_abs = mean(&xs.iter().map(|x| x.abs()).collect::<Vec<_>>());
            let var = mean(&xs.iter().map(|x| (x - m) * (x - m)).collect::<Vec<_>>());
            let sqrt_n = (n as f64).sqrt();
            // SE(mean) = sqrt(2) b / sqrt(n); SE(|X|) = b / sqrt(n);
            // SE(X^2) = sqrt(20) b^2 / sqrt(n).
            assert!(
                m.abs() < 6.0 * 2f64.sqrt() * scale / sqrt_n,
                "{scale}: mean {m}"
            );
            assert!(
                (mean_abs - scale).abs() < 6.0 * scale / sqrt_n,
                "{scale}: mean |x| {mean_abs}"
            );
            assert!(
                (var - 2.0 * scale * scale).abs() < 6.0 * 20f64.sqrt() * scale * scale / sqrt_n,
                "{scale}: variance {var}"
            );
        }
    }

    /// Over many seeded draws the noisy count centres on the true count and
    /// spreads like Laplace(1 / epsilon). With epsilon = 3 and a true count
    /// of 3 the clamp at zero has probability e^-9 / 2, so it does not bias
    /// the estimate.
    #[test]
    fn noisy_count_is_unbiased_with_the_budgets_scale() {
        let s = statutes(3);
        let budget = PrivacyBudget::relaxed();
        let scale = 1.0 / budget.epsilon;
        let mut rng = StdRng::seed_from_u64(2026);
        let n = 4_000;
        let counts: Vec<f64> = (0..n)
            .map(|_| differential_private_analysis_with_rng(&s, budget, &mut rng).count)
            .collect();
        let m = mean(&counts);
        let mad = mean(&counts.iter().map(|c| (c - 3.0).abs()).collect::<Vec<_>>());
        let sqrt_n = (n as f64).sqrt();
        assert!(
            (m - 3.0).abs() < 6.0 * 2f64.sqrt() * scale / sqrt_n,
            "mean {m}"
        );
        assert!(
            (mad - scale).abs() < 6.0 * scale / sqrt_n,
            "mean |dev| {mad}"
        );
    }
}

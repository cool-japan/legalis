//! Tests of the accountant, the mechanisms and the helpers.

use proptest::prelude::*;

use super::*;
use crate::rand::{DeterministicRng, SecureRandom, SystemRandom};

fn eps(s: &str) -> Epsilon {
    Epsilon::parse(s).unwrap()
}
fn delta(s: &str) -> Delta {
    Delta::parse(s).unwrap()
}
fn rho(s: &str) -> Rho {
    Rho::parse(s).unwrap()
}

#[test]
fn pure_budget_refuses_exactly_past_the_edge() {
    let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(eps("1"))).unwrap();
    // Thirds of the grid: 333333333333333333 units each, three of them fit.
    let third = PrivacyCost::pure(Epsilon::from_units(EPSILON_SCALE / 3).unwrap());
    for _ in 0..3 {
        acc.charge(third).unwrap();
    }
    // One unit is left.
    assert_eq!(
        acc.remaining(),
        PrivacyCost::pure(Epsilon::from_units(1).unwrap())
    );
    let before = acc.clone();
    let err = acc
        .charge(PrivacyCost::pure(Epsilon::from_units(2).unwrap()))
        .unwrap_err();
    match &err {
        CryptoError::BudgetExhausted {
            requested,
            remaining,
        } => {
            assert_eq!(
                **requested,
                PrivacyCost::pure(Epsilon::from_units(2).unwrap())
            );
            assert_eq!(
                **remaining,
                PrivacyCost::pure(Epsilon::from_units(1).unwrap())
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(acc, before, "a refused charge changes nothing");
    acc.charge(PrivacyCost::pure(Epsilon::from_units(1).unwrap()))
        .unwrap();
    assert_eq!(acc.remaining(), PrivacyCost::pure(Epsilon::ZERO));
    assert_eq!(acc.releases(), 4);
    assert!(
        err.to_string()
            .contains("remaining epsilon 0.000000000000000001")
    );
}

#[test]
fn decimal_parameters_compose_exactly() {
    let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(eps("1"))).unwrap();
    for _ in 0..10 {
        acc.charge(PrivacyCost::pure(Epsilon::from_f64(0.1).unwrap()))
            .unwrap();
    }
    assert!(
        acc.charge(PrivacyCost::pure(Epsilon::from_units(1).unwrap()))
            .unwrap_err()
            .is_budget_exhausted()
    );
}

#[test]
fn basic_approximate_budget_sums_both_parameters() {
    let mut acc =
        PrivacyAccountant::new(PrivacyBudget::approximate(eps("2"), delta("0.00001"))).unwrap();
    acc.charge(PrivacyCost::approximate(eps("0.5"), delta("0.000004")))
        .unwrap();
    acc.charge(PrivacyCost::pure(eps("0.5"))).unwrap();
    acc.charge(PrivacyCost::approximate(eps("0.5"), delta("0.000006")))
        .unwrap();
    assert_eq!(
        acc.spent(),
        PrivacyCost::approximate(eps("1.5"), delta("0.00001"))
    );
    // Delta is used up even though epsilon is not.
    let err = acc
        .charge(PrivacyCost::approximate(
            eps("0.1"),
            Delta::from_units(1).unwrap(),
        ))
        .unwrap_err();
    assert!(err.is_budget_exhausted());
    acc.charge(PrivacyCost::pure(eps("0.5"))).unwrap();
    // zCDP costs are not accepted by an (epsilon, delta) budget.
    assert!(
        acc.check(PrivacyCost::zcdp(rho("0.1")))
            .unwrap_err()
            .is_unsupported()
    );
}

#[test]
fn advanced_composition_plan() {
    // 100 queries of 0.1 with delta' = 1e-6: total 6.30823... (hand value in
    // convert.rs), well below the basic 10.
    let plan = AdvancedComposition::new(eps("0.1"), Delta::ZERO, 100, delta("0.000001")).unwrap();
    assert!(
        PrivacyAccountant::new(PrivacyBudget::advanced(eps("6.3"), delta("0.000001"), plan))
            .unwrap_err()
            .is_malformed()
    );
    let mut acc = PrivacyAccountant::new(PrivacyBudget::advanced(
        eps("6.31"),
        delta("0.000001"),
        plan,
    ))
    .unwrap();
    // Per-query bound enforced.
    assert!(
        acc.charge(PrivacyCost::pure(eps("0.11")))
            .unwrap_err()
            .is_budget_exhausted()
    );
    for _ in 0..100 {
        acc.charge(PrivacyCost::pure(eps("0.1"))).unwrap();
    }
    let err = acc.charge(PrivacyCost::pure(eps("0.01"))).unwrap_err();
    assert!(err.is_budget_exhausted());
    assert_eq!(
        acc.remaining(),
        PrivacyCost::approximate(Epsilon::ZERO, Delta::ZERO)
    );
    // A budget the basic sum fits uses the basic sum (no slack needed).
    let small = AdvancedComposition::new(eps("0.1"), Delta::ZERO, 10, delta("0.000001")).unwrap();
    PrivacyAccountant::new(PrivacyBudget::advanced(
        eps("1"),
        Delta::from_units(1).unwrap(),
        small,
    ))
    .unwrap();
    let restored = PrivacyAccountant::from_bytes(&acc.to_bytes()).unwrap();
    assert_eq!(restored, acc);
}

#[test]
fn zcdp_budget_converts_pure_costs_and_reports_epsilon() {
    let mut acc = PrivacyAccountant::new(PrivacyBudget::zcdp(rho("0.5"))).unwrap();
    // epsilon 0.5 pure is 0.125 zCDP.
    acc.charge(PrivacyCost::pure(eps("0.5"))).unwrap();
    acc.charge(PrivacyCost::zcdp(rho("0.375"))).unwrap();
    assert_eq!(acc.spent(), PrivacyCost::zcdp(rho("0.5")));
    assert!(
        acc.charge(PrivacyCost::zcdp(Rho::from_units(1).unwrap()))
            .unwrap_err()
            .is_budget_exhausted()
    );
    // rho 0.5 at delta 1e-6: 5.756521769... (BS16 Prop. 1.3).
    let e = acc.spent_as_approximate(delta("0.000001")).unwrap();
    assert!(
        e.to_f64() >= 5.756_521_769_756_93 && e.to_f64() < 5.756_521_78,
        "{e}"
    );
    assert!(
        acc.check(PrivacyCost::approximate(eps("0.1"), delta("0.1")))
            .unwrap_err()
            .is_unsupported()
    );
    let pure = PrivacyAccountant::new(PrivacyBudget::pure(eps("1"))).unwrap();
    assert!(
        pure.check(PrivacyCost::zcdp(rho("0.01")))
            .unwrap_err()
            .is_unsupported()
    );
    assert!(
        pure.spent_as_approximate(delta("0.1"))
            .unwrap_err()
            .is_unsupported()
    );
}

#[test]
fn charge_all_is_all_or_nothing() {
    let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(eps("1"))).unwrap();
    let err = acc
        .charge_all(&[PrivacyCost::pure(eps("0.6")), PrivacyCost::pure(eps("0.6"))])
        .unwrap_err();
    assert!(err.is_budget_exhausted());
    assert_eq!(acc.releases(), 0);
    assert_eq!(
        acc.charge_all(&[PrivacyCost::pure(eps("0.5")); 2])
            .unwrap()
            .len(),
        2
    );
    assert!(
        acc.charge(PrivacyCost::pure(Epsilon::ZERO))
            .unwrap_err()
            .is_malformed()
    );
    assert!(PrivacyAccountant::new(PrivacyBudget::pure(Epsilon::ZERO)).is_err());
}

#[test]
fn state_survives_a_restart_and_parsing_is_strict() {
    let mut acc =
        PrivacyAccountant::new(PrivacyBudget::approximate(eps("1"), delta("0.001"))).unwrap();
    acc.charge(PrivacyCost::approximate(eps("0.25"), delta("0.0005")))
        .unwrap();
    let bytes = acc.to_bytes();
    assert_eq!(&bytes[..5], b"LGYA\x01");
    let mut restored = PrivacyAccountant::from_bytes(&bytes).unwrap();
    assert_eq!(restored, acc);
    let text = acc.to_string();
    assert_eq!(text.parse::<PrivacyAccountant>().unwrap(), acc);
    let json = serde_json::to_string(&acc).unwrap();
    assert_eq!(
        serde_json::from_str::<PrivacyAccountant>(&json).unwrap(),
        acc
    );
    restored
        .charge(PrivacyCost::approximate(eps("0.75"), delta("0.0005")))
        .unwrap();
    assert!(
        restored
            .charge(PrivacyCost::pure(Epsilon::from_units(1).unwrap()))
            .is_err()
    );

    // Spent beyond the budget is refused.
    let mut forged = bytes.clone();
    let spent_eps_at = 5 + 1 + 32;
    forged[spent_eps_at..spent_eps_at + 16].copy_from_slice(&(2 * EPSILON_SCALE).to_be_bytes());
    assert!(
        PrivacyAccountant::from_bytes(&forged)
            .unwrap_err()
            .is_malformed()
    );
    // Trailing byte, truncation, bad version, unknown kind.
    let mut long = bytes.clone();
    long.push(0);
    assert!(PrivacyAccountant::from_bytes(&long).is_err());
    assert!(PrivacyAccountant::from_bytes(&bytes[..bytes.len() - 1]).is_err());
    let mut v2 = bytes.clone();
    v2[4] = 2;
    assert!(
        PrivacyAccountant::from_bytes(&v2)
            .unwrap_err()
            .is_unsupported()
    );
    let mut kind = bytes;
    kind[5] = 9;
    assert!(
        PrivacyAccountant::from_bytes(&kind)
            .unwrap_err()
            .is_malformed()
    );
}

/// Real accountant states of the three simple budget kinds, after one
/// charge each.
fn accountant_samples() -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let budgets = [
        (PrivacyBudget::pure(eps("2")), PrivacyCost::pure(eps("0.5"))),
        (
            PrivacyBudget::approximate(eps("1"), delta("0.001")),
            PrivacyCost::approximate(eps("0.25"), delta("0.0005")),
        ),
        (
            PrivacyBudget::zcdp(rho("1")),
            PrivacyCost::zcdp(rho("0.125")),
        ),
    ];
    for (budget, cost) in budgets {
        let mut acc = PrivacyAccountant::new(budget).unwrap();
        acc.charge(cost).unwrap();
        out.push(acc.to_bytes());
    }
    out
}

proptest! {
    #![proptest_config(crate::fuzz::config())]

    /// Truncations, bit flips, edited length fields and moved bytes of
    /// real accountant states: never a panic, and a state that still
    /// parses re-encodes to exactly the same bytes.
    #[test]
    fn mutated_real_accountants_never_panic_and_round_trip(
        which in 0usize..3,
        muts in crate::fuzz::mutations(),
    ) {
        let samples = accountant_samples();
        let mutated = crate::fuzz::mutate(&samples[which], &muts);
        if let Ok(acc) = PrivacyAccountant::from_bytes(&mutated) {
            prop_assert_eq!(acc.to_bytes(), mutated);
        }
    }
}

proptest! {
    #[test]
    fn accountant_parsing_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
        let _ = PrivacyAccountant::from_bytes(&bytes);
        let mut framed = b"LGYA\x01".to_vec();
        framed.extend_from_slice(&bytes);
        let _ = PrivacyAccountant::from_bytes(&framed);
    }

    #[test]
    fn parameter_parsing_never_panics(text in ".{0,40}") {
        let _ = Epsilon::parse(&text);
        let _ = Delta::parse(&text);
    }

    #[test]
    fn clipping_never_exceeds_the_bound(
        v in proptest::collection::vec(any::<i64>(), 0..16),
        bound in 1u64..1_000_000_000_000,
    ) {
        let c = clip_l2(&v, bound).unwrap();
        let n2: u128 = c.iter().map(|&x| u128::from(x.unsigned_abs()).pow(2)).sum();
        prop_assert!(n2 <= u128::from(bound) * u128::from(bound));
        for (a, b) in v.iter().zip(&c) {
            prop_assert!(b.unsigned_abs() <= a.unsigned_abs());
            prop_assert!(*b == 0 || (a.signum() == b.signum()));
        }
    }
}

#[test]
fn mechanisms_release_only_against_their_own_charge() {
    let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(eps("2"))).unwrap();
    let a = LaplaceMechanism::new(eps("0.5"), 1).unwrap();
    let b = LaplaceMechanism::new(eps("0.25"), 1).unwrap();
    let charge = acc.charge(b.cost()).unwrap();
    assert!(
        a.release(charge, 10, &mut SystemRandom)
            .unwrap_err()
            .is_malformed()
    );
    assert!(LaplaceMechanism::new(Epsilon::ZERO, 1).is_err());
    assert!(LaplaceMechanism::new(eps("1"), 0).is_err());
    assert!(GaussianMechanism::zcdp(rho("1"), 0).is_err());
    assert!(GaussianMechanism::approximate(eps("1"), Delta::ZERO, 1).is_err());
    // A refused charge releases nothing.
    let mut small = PrivacyAccountant::new(PrivacyBudget::pure(eps("0.1"))).unwrap();
    assert!(
        a.release_with(&mut small, 10, &mut SystemRandom)
            .unwrap_err()
            .is_budget_exhausted()
    );
}

#[test]
fn laplace_mechanism_scale_matches_its_parameters() {
    // epsilon = 0.5, sensitivity 3: scale 6, mean |noise| = 2q/(1 - q^2)
    // with q = e^(-1/6) (CKS20 Lemma 30): 5.9861...
    let m = LaplaceMechanism::new(eps("0.5"), 3).unwrap();
    let budget = PrivacyBudget::pure(Epsilon::from_units(MAX_EPSILON * EPSILON_SCALE).unwrap());
    let mut acc = PrivacyAccountant::new(budget).unwrap();
    let mut rng = DeterministicRng::from_seed([21; 32]);
    let n = 20_000;
    let total: i64 = (0..n)
        .map(|_| m.release_with(&mut acc, 0, &mut rng).unwrap().abs())
        .sum();
    #[allow(clippy::cast_precision_loss)]
    let mean = total as f64 / f64::from(n);
    let q = (-1.0f64 / 6.0).exp();
    let expected = 2.0 * q / (1.0 - q * q);
    // Standard deviation of |noise| is about 6; 5 sigma over 20 000 draws.
    assert!((mean - expected).abs() < 0.22, "{mean} vs {expected}");
}

#[test]
fn gaussian_mechanism_variance_and_calibration() {
    let g = GaussianMechanism::zcdp(rho("0.125"), 1).unwrap();
    assert_eq!(g.sigma_squared(), (EPSILON_SCALE, EPSILON_SCALE / 4));
    let mut acc = PrivacyAccountant::new(PrivacyBudget::zcdp(
        Rho::from_units(MAX_EPSILON * EPSILON_SCALE).unwrap(),
    ))
    .unwrap();
    let mut rng = DeterministicRng::from_seed([22; 32]);
    let n = 20_000;
    let sq: i64 = (0..n)
        .map(|_| g.release_with(&mut acc, 0, &mut rng).unwrap().pow(2))
        .sum();
    #[allow(clippy::cast_precision_loss)]
    let var = sq as f64 / f64::from(n);
    assert!((var - 4.0).abs() < 0.25, "{var}");

    let ga = GaussianMechanism::approximate(eps("1"), delta("0.000001"), 1).unwrap();
    assert_eq!(
        ga.cost(),
        PrivacyCost::approximate(eps("1"), delta("0.000001"))
    );
    let r = ga.rho().to_f64();
    assert!(r <= 0.017_468_904_8 && r > 0.017_468_9, "{r}");
    assert!(zcdp_to_approximate(ga.rho(), delta("0.000001")).unwrap() <= eps("1.000001"));
}

#[test]
fn randomized_response_flip_probability() {
    // P(flip) = 1/(1 + e) = 0.268941...; 40 000 draws, 5 sigma = 0.0111.
    let rr = RandomizedResponse::new(eps("1")).unwrap();
    let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(
        Epsilon::from_units(MAX_EPSILON * EPSILON_SCALE).unwrap(),
    ))
    .unwrap();
    let mut rng = DeterministicRng::from_seed([23; 32]);
    let n = 40_000;
    let flips = (0..n)
        .filter(|_| {
            !rr.release(acc.charge(rr.cost()).unwrap(), true, &mut rng)
                .unwrap()
        })
        .count();
    #[allow(clippy::cast_precision_loss)]
    let f = flips as f64 / f64::from(n);
    let expected = 1.0 / (1.0 + 1f64.exp());
    assert!((f - expected).abs() < 0.0111, "{f} vs {expected}");
}

#[test]
fn permute_and_flip_selection_probabilities() {
    // Two candidates, gap g = 2, epsilon = 1, sensitivity 1, not monotone:
    // P(second) = exp(-1 * 2 / 2) / 2 = e^-1 / 2 = 0.18394; with three
    // candidates of which two are tied best, each best is chosen with
    // probability (1 - P(third))/2.
    let pf = PermuteAndFlip::new(eps("1"), 1, false).unwrap();
    let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(
        Epsilon::from_units(MAX_EPSILON * EPSILON_SCALE).unwrap(),
    ))
    .unwrap();
    let mut rng = DeterministicRng::from_seed([24; 32]);
    let n = 40_000;
    let second = (0..n)
        .filter(|_| {
            pf.select(acc.charge(pf.cost()).unwrap(), &[5, 3], &mut rng)
                .unwrap()
                == 1
        })
        .count();
    #[allow(clippy::cast_precision_loss)]
    let f = second as f64 / f64::from(n);
    let expected = (-1.0f64).exp() / 2.0;
    assert!((f - expected).abs() < 0.0097, "{f} vs {expected}");
    // Monotone: the exponent doubles: e^-2 / 2.
    let pfm = PermuteAndFlip::new(eps("1"), 1, true).unwrap();
    let second = (0..n)
        .filter(|_| {
            pfm.select(acc.charge(pfm.cost()).unwrap(), &[5, 3], &mut rng)
                .unwrap()
                == 1
        })
        .count();
    #[allow(clippy::cast_precision_loss)]
    let f = second as f64 / f64::from(n);
    assert!((f - (-2.0f64).exp() / 2.0).abs() < 0.0072, "{f}");
    assert!(
        pf.select(acc.charge(pf.cost()).unwrap(), &[], &mut rng)
            .is_err()
    );
    // A single candidate is always chosen.
    assert_eq!(
        pf.select(acc.charge(pf.cost()).unwrap(), &[-7], &mut rng)
            .unwrap(),
        0
    );
}

#[test]
fn helpers_derive_sensitivity_from_the_bounds() {
    let b = Bounds::new(-10, 30).unwrap();
    assert_eq!(b.sum_sensitivity(Neighbouring::AddRemove).unwrap(), 30);
    assert_eq!(b.sum_sensitivity(Neighbouring::Replace).unwrap(), 40);
    assert!(
        Bounds::new(0, 0)
            .unwrap()
            .sum_sensitivity(Neighbouring::AddRemove)
            .is_err()
    );
    assert!(Bounds::new(5, 4).is_err());
    let full = Bounds::new(i64::MIN, i64::MAX).unwrap();
    assert_eq!(
        full.sum_sensitivity(Neighbouring::Replace).unwrap(),
        u64::MAX
    );
    assert_eq!(
        full.sum_sensitivity(Neighbouring::AddRemove).unwrap(),
        1u64 << 63
    );

    // A sum's noise is calibrated on the clamped sensitivity: with a huge
    // epsilon the noise is almost always 0 and the clamped sum comes out.
    let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(
        Epsilon::from_units(MAX_EPSILON * EPSILON_SCALE).unwrap(),
    ))
    .unwrap();
    let mut rng = DeterministicRng::from_seed([25; 32]);
    let s = noisy_sum(
        &mut acc,
        Noise::Laplace(eps("100000")),
        Neighbouring::AddRemove,
        &[5, 50, -100],
        b,
        &mut rng,
    )
    .unwrap();
    assert_eq!(s, 5 + 30 - 10);
    let h = noisy_histogram(
        &mut acc,
        Noise::Laplace(eps("100000")),
        Neighbouring::Replace,
        &[3, 0, 9],
        &mut rng,
    )
    .unwrap();
    assert_eq!(h, vec![3, 0, 9]);
    let mut zacc = PrivacyAccountant::new(PrivacyBudget::zcdp(rho("1000000"))).unwrap();
    let m = noisy_mean(
        &mut zacc,
        Noise::GaussianZcdp(rho("100000")),
        Neighbouring::AddRemove,
        &[10, 20, 30],
        Bounds::new(0, 100).unwrap(),
        &mut rng,
    )
    .unwrap();
    assert_eq!((m.noisy_sum(), m.noisy_count()), (60, 3));
    assert!((m.mean() - 20.0).abs() < 1e-12);
    let mut aacc =
        PrivacyAccountant::new(PrivacyBudget::approximate(eps("1000"), delta("0.5"))).unwrap();
    let c = noisy_count(
        &mut aacc,
        Noise::GaussianApproximate(eps("100"), delta("0.1")),
        Neighbouring::AddRemove,
        77,
        &mut rng,
    )
    .unwrap();
    assert!((c - 77).abs() <= 1);
}

#[test]
fn noisy_mean_charges_half_of_the_noise_twice() {
    let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(eps("1"))).unwrap();
    noisy_mean(
        &mut acc,
        Noise::Laplace(eps("1")),
        Neighbouring::AddRemove,
        &[1, 2],
        Bounds::new(0, 10).unwrap(),
        &mut SystemRandom,
    )
    .unwrap();
    assert_eq!(acc.spent(), PrivacyCost::pure(eps("1")));
    assert_eq!(acc.releases(), 2);
    assert!(
        noisy_mean(
            &mut acc,
            Noise::Laplace(eps("0.1")),
            Neighbouring::AddRemove,
            &[1],
            Bounds::new(0, 10).unwrap(),
            &mut SystemRandom
        )
        .unwrap_err()
        .is_budget_exhausted()
    );
    assert_eq!(acc.releases(), 2);
}

#[test]
fn clipped_vector_sum() {
    let mut acc = PrivacyAccountant::new(PrivacyBudget::zcdp(rho("1000000"))).unwrap();
    let mut rng = DeterministicRng::from_seed([26; 32]);
    let vs = vec![vec![300, -400], vec![3, 4]];
    // Clipped to norm 50: [30, -40] + [3, 4] = [33, -36]; rho huge means
    // sigma^2 = 2500 / 2e5 = 0.0125, so the noise is almost surely 0.
    let out = noisy_clipped_sum(
        &mut acc,
        Noise::GaussianZcdp(rho("100000")),
        Neighbouring::AddRemove,
        &vs,
        50,
        &mut rng,
    )
    .unwrap();
    assert_eq!(out, vec![33, -36]);
    assert!(
        noisy_clipped_sum(
            &mut acc,
            Noise::Laplace(eps("1")),
            Neighbouring::AddRemove,
            &vs,
            50,
            &mut rng
        )
        .unwrap_err()
        .is_unsupported()
    );
    assert!(
        noisy_clipped_sum(
            &mut acc,
            Noise::GaussianZcdp(rho("1")),
            Neighbouring::AddRemove,
            &[vec![1], vec![1, 2]],
            50,
            &mut rng
        )
        .unwrap_err()
        .is_malformed()
    );
    // Exact clipping of a vector whose norm is irrational: [1, 1, 1] to 1
    // gives [0, 0, 0] (each 1 * 1 / ceil(sqrt 3) = 1/2, rounded down).
    assert_eq!(clip_l2(&[1, 1, 1], 1).unwrap(), vec![0, 0, 0]);
    assert_eq!(clip_l2(&[i64::MIN, i64::MAX], 1).unwrap().len(), 2);
}

#[test]
fn clipped_vector_sum_with_huge_bounds_is_a_typed_error_not_a_panic() {
    // Regression: the replace-one sensitivity 4 * l2_bound^2 overflowed
    // u128 for l2_bound >= 2^63 (a panic with overflow checks, a quarter of
    // the required noise without them).
    let vs = vec![vec![1, 2], vec![3, 4]];
    for bound in [(1u64 << 63) - 1, 1u64 << 63, 3u64 << 62, u64::MAX] {
        for neighbouring in [Neighbouring::AddRemove, Neighbouring::Replace] {
            let mut acc = PrivacyAccountant::new(PrivacyBudget::zcdp(rho("1000"))).unwrap();
            let mut rng = DeterministicRng::from_seed([27; 32]);
            let out = noisy_clipped_sum(
                &mut acc,
                Noise::GaussianZcdp(rho("1")),
                neighbouring,
                &vs,
                bound,
                &mut rng,
            );
            let overflows = neighbouring == Neighbouring::Replace && bound >= 1u64 << 63;
            if overflows {
                assert!(
                    out.as_ref().is_err_and(CryptoError::is_limit_exceeded),
                    "bound {bound} {neighbouring:?}: {out:?}"
                );
                // Nothing was charged for the refused release.
                assert_eq!(acc.releases(), 0);
            } else {
                // Representable sensitivities either release or fail typed.
                assert!(
                    out.as_ref()
                        .map_or_else(|e| e.is_limit_exceeded(), |v| v.len() == 2),
                    "bound {bound} {neighbouring:?}: {out:?}"
                );
            }
        }
    }
}

#[test]
fn extreme_clamping_bounds_do_not_overflow() {
    // The same overflow class for clamped sums: the widest bounds give the
    // largest representable sensitivity under both relations, and the sum
    // helper releases (or refuses typed) without a panic.
    let bounds = Bounds::new(i64::MIN, i64::MAX).unwrap();
    assert_eq!(
        bounds.sum_sensitivity(Neighbouring::Replace).unwrap(),
        u64::MAX
    );
    assert_eq!(
        bounds.sum_sensitivity(Neighbouring::AddRemove).unwrap(),
        1u64 << 63
    );
    for neighbouring in [Neighbouring::AddRemove, Neighbouring::Replace] {
        let mut acc = PrivacyAccountant::new(PrivacyBudget::zcdp(rho("1000"))).unwrap();
        let out = noisy_sum(
            &mut acc,
            Noise::GaussianZcdp(rho("1")),
            neighbouring,
            &[i64::MIN, i64::MAX, 0],
            bounds,
            &mut DeterministicRng::from_seed([28; 32]),
        );
        assert!(
            out.as_ref()
                .map_or_else(CryptoError::is_limit_exceeded, |_| true),
            "{neighbouring:?}: {out:?}"
        );
    }
}

#[test]
fn resolution_encodes_exactly() {
    let r = Resolution::new(3).unwrap();
    assert_eq!(r.encode(1.0005).unwrap(), 1000); // 1.0005 is 1.000499999... as a double
    // 0.0025 is 0.00250000000000000005204... as a double: just above the tie.
    assert_eq!(r.encode(2.5e-3).unwrap(), 3);
    assert_eq!(Resolution::new(0).unwrap().encode(2.5).unwrap(), 2); // exact tie: to even
    assert_eq!(r.encode(-1.5).unwrap(), -1500);
    assert!(r.encode(1e20).unwrap_err().is_limit_exceeded());
    assert!(r.encode(f64::INFINITY).is_err());
    assert!(Resolution::new(16).is_err());
    assert_eq!(
        r.decode_all(&r.encode_all(&[0.25, -3.0]).unwrap()),
        vec![0.25, -3.0]
    );
}

#[test]
fn deterministic_under_an_injected_generator_random_otherwise() {
    let run = |rng: &mut dyn SecureRandom| {
        let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(eps("100"))).unwrap();
        (0..32)
            .map(|_| {
                noisy_count(
                    &mut acc,
                    Noise::Laplace(eps("1")),
                    Neighbouring::AddRemove,
                    100,
                    rng,
                )
                .unwrap()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        run(&mut DeterministicRng::from_seed([9; 32])),
        run(&mut DeterministicRng::from_seed([9; 32]))
    );
    assert_ne!(
        run(&mut DeterministicRng::from_seed([9; 32])),
        run(&mut DeterministicRng::from_seed([10; 32]))
    );
    assert_ne!(run(&mut SystemRandom), run(&mut SystemRandom));
}

use crate::CryptoError;

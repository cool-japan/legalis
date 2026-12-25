//! The few statistics this crate reports: Wilson score bounds, chi-square
//! survival, exact binomial tails and ordinary least squares.
//!
//! References: E. B. Wilson, "Probable inference, the law of succession, and
//! statistical inference", JASA 22 (1927); W. H. Press et al., *Numerical
//! Recipes*, 3rd ed., sections 6.1 (log gamma, Lanczos) and 6.2 (regularised
//! incomplete gamma: series and continued fraction). The reference values of
//! the tests come from SciPy 1.17 (`scipy.stats`).

/// The two-sided 95 % normal quantile.
pub(crate) const Z_95: f64 = 1.959_963_984_540_054;

/// The lower bound of the Wilson score interval for `successes` out of
/// `trials` at normal quantile `z`; 0 without trials.
pub(crate) fn wilson_lower_bound(successes: usize, trials: usize, z: f64) -> f64 {
    if trials == 0 {
        return 0.0;
    }
    let n = trials as f64;
    let p = successes.min(trials) as f64 / n;
    let z2 = z * z;
    let centre = p + z2 / (2.0 * n);
    let spread = z * ((p * (1.0 - p) + z2 / (4.0 * n)) / n).sqrt();
    ((centre - spread) / (1.0 + z2 / n)).clamp(0.0, 1.0)
}

/// Lanczos approximation of ln Γ(x) for x > 0.
fn ln_gamma(x: f64) -> f64 {
    const COEFFICIENTS: [f64; 14] = [
        57.156_235_665_862_92,
        -59.597_960_355_475_49,
        14.136_097_974_741_746,
        -0.491_913_816_097_620_2,
        0.339_946_499_848_118_9e-4,
        0.465_236_289_270_485_8e-4,
        -0.983_744_753_048_795_6e-4,
        0.158_088_703_224_912_5e-3,
        -0.210_264_441_724_104_9e-3,
        0.217_439_618_115_212_64e-3,
        -0.164_318_106_536_763_9e-3,
        0.844_182_239_838_527_4e-4,
        -0.261_908_384_015_814_1e-4,
        0.368_991_826_595_316_23e-5,
    ];
    let mut y = x;
    let shifted = x + 5.242_187_5;
    let base = (x + 0.5) * shifted.ln() - shifted;
    let mut series = 0.999_999_999_999_997_1;
    for c in COEFFICIENTS {
        y += 1.0;
        series += c / y;
    }
    base + (2.506_628_274_631_000_5 * series / x).ln()
}

/// The regularised upper incomplete gamma function Q(a, x).
fn upper_gamma_regularised(a: f64, x: f64) -> f64 {
    const EPSILON: f64 = 1e-16;
    const TINY: f64 = 1e-300;
    if x <= 0.0 {
        return 1.0;
    }
    let prefix = (a * x.ln() - x - ln_gamma(a)).exp();
    if x < a + 1.0 {
        // Series for P(a, x).
        let mut term = 1.0 / a;
        let mut sum = term;
        let mut denominator = a;
        for _ in 0..10_000 {
            denominator += 1.0;
            term *= x / denominator;
            sum += term;
            if term.abs() < sum.abs() * EPSILON {
                break;
            }
        }
        (1.0 - sum * prefix).clamp(0.0, 1.0)
    } else {
        // Continued fraction for Q(a, x) (modified Lentz).
        let mut b = x + 1.0 - a;
        let mut c = 1.0 / TINY;
        let mut d = 1.0 / b;
        let mut h = d;
        for i in 1..10_000 {
            let an = -f64::from(i) * (f64::from(i) - a);
            b += 2.0;
            d = an * d + b;
            if d.abs() < TINY {
                d = TINY;
            }
            c = b + an / c;
            if c.abs() < TINY {
                c = TINY;
            }
            d = 1.0 / d;
            let delta = d * c;
            h *= delta;
            if (delta - 1.0).abs() < EPSILON {
                break;
            }
        }
        (prefix * h).clamp(0.0, 1.0)
    }
}

/// The survival function of the chi-square distribution with
/// `degrees_of_freedom` > 0; 1 when there are none.
pub(crate) fn chi_square_sf(statistic: f64, degrees_of_freedom: usize) -> f64 {
    if degrees_of_freedom == 0 {
        return 1.0;
    }
    upper_gamma_regularised(degrees_of_freedom as f64 / 2.0, statistic / 2.0)
}

/// The chi-square test of homogeneity of a 2 x k table given as
/// `(positive, total)` per group, without continuity correction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ContingencyTest {
    pub(crate) statistic: f64,
    pub(crate) p_value: f64,
}

/// Groups without observations are ignored. With fewer than two groups, or
/// when every observation has the same outcome, the table carries no evidence
/// of a difference: statistic 0, p-value 1.
pub(crate) fn contingency_test(
    groups: impl IntoIterator<Item = (usize, usize)>,
) -> ContingencyTest {
    let groups: Vec<(f64, f64)> = groups
        .into_iter()
        .filter(|&(_, total)| total > 0)
        .map(|(positive, total)| (positive as f64, total as f64))
        .collect();
    let total: f64 = groups.iter().map(|g| g.1).sum();
    let positive: f64 = groups.iter().map(|g| g.0).sum();
    let none = ContingencyTest {
        statistic: 0.0,
        p_value: 1.0,
    };
    if groups.len() < 2 || positive <= 0.0 || positive >= total {
        return none;
    }
    let rate = positive / total;
    let statistic: f64 = groups
        .iter()
        .map(|&(observed, size)| {
            let expected_positive = size * rate;
            let expected_negative = size - expected_positive;
            let difference = observed - expected_positive;
            difference * difference * (1.0 / expected_positive + 1.0 / expected_negative)
        })
        .sum();
    ContingencyTest {
        statistic,
        p_value: chi_square_sf(statistic, groups.len() - 1),
    }
}

/// ln of the binomial probability of `k` successes in `n` trials.
fn ln_binomial_pmf(k: usize, n: usize, p: f64) -> f64 {
    let (k_f, n_f) = (k as f64, n as f64);
    ln_gamma(n_f + 1.0) - ln_gamma(k_f + 1.0) - ln_gamma(n_f - k_f + 1.0)
        + k_f * p.ln()
        + (n_f - k_f) * (-p).ln_1p()
}

/// P(X >= k) for X ~ Binomial(n, p) with 0 < p < 1.
pub(crate) fn binomial_upper_tail(k: usize, n: usize, p: f64) -> f64 {
    if k == 0 {
        return 1.0;
    }
    (k..=n)
        .map(|i| ln_binomial_pmf(i, n, p).exp())
        .sum::<f64>()
        .clamp(0.0, 1.0)
}

/// P(X <= k) for X ~ Binomial(n, p) with 0 < p < 1.
pub(crate) fn binomial_lower_tail(k: usize, n: usize, p: f64) -> f64 {
    (0..=k.min(n))
        .map(|i| ln_binomial_pmf(i, n, p).exp())
        .sum::<f64>()
        .clamp(0.0, 1.0)
}

/// An ordinary least squares line `y = intercept + slope * x`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LinearFit {
    pub(crate) slope: f64,
    pub(crate) intercept: f64,
    /// 1 - SS_res / SS_tot; 1 when every y is equal (the line is exact).
    pub(crate) r_squared: f64,
    /// Standard deviation of the residuals (n - 2 degrees of freedom; 0 for
    /// two points).
    pub(crate) residual_std_dev: f64,
}

/// Fits a line; `None` with fewer than two points or a constant x.
pub(crate) fn linear_fit(points: &[(f64, f64)]) -> Option<LinearFit> {
    if points.len() < 2 {
        return None;
    }
    let n = points.len() as f64;
    let mean_x = points.iter().map(|p| p.0).sum::<f64>() / n;
    let mean_y = points.iter().map(|p| p.1).sum::<f64>() / n;
    let sxx: f64 = points.iter().map(|p| (p.0 - mean_x).powi(2)).sum();
    if sxx <= 0.0 {
        return None;
    }
    let sxy: f64 = points.iter().map(|p| (p.0 - mean_x) * (p.1 - mean_y)).sum();
    let slope = sxy / sxx;
    let intercept = mean_y - slope * mean_x;
    let ss_res: f64 = points
        .iter()
        .map(|p| (p.1 - intercept - slope * p.0).powi(2))
        .sum();
    let ss_tot: f64 = points.iter().map(|p| (p.1 - mean_y).powi(2)).sum();
    let r_squared = if ss_tot > 0.0 {
        (1.0 - ss_res / ss_tot).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let residual_std_dev = if points.len() > 2 {
        (ss_res / (n - 2.0)).sqrt()
    } else {
        0.0
    };
    Some(LinearFit {
        slope,
        intercept,
        r_squared,
        residual_std_dev,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() <= 1e-10 * expected.abs().max(1e-30),
            "{actual} != {expected}"
        );
    }

    #[test]
    fn chi_square_survival_matches_scipy() {
        for (x, df, expected) in [
            (75.0, 1, 4.707_140_590_140_388e-18),
            (3.84, 1, 0.050_043_521_248_705_085),
            (10.0, 3, 0.018_566_135_463_043_23),
            (0.5, 2, 0.778_800_783_071_404_9),
            (100.0, 20, 1.259_608_459_166_093_6e-12),
            (25.0, 50, 0.998_807_551_151_768_3),
        ] {
            close(chi_square_sf(x, df), expected);
        }
        assert_eq!(chi_square_sf(0.0, 3), 1.0);
    }

    #[test]
    fn contingency_matches_scipy_without_correction() {
        let two = contingency_test([(90, 100), (30, 100)]);
        close(two.statistic, 75.0);
        close(two.p_value, 4.707_140_590_140_388e-18);
        let three = contingency_test([(40, 60), (30, 60), (10, 60)]);
        close(three.statistic, 31.5);
        close(three.p_value, 1.444_980_246_109_245_6e-7);
        assert_eq!(contingency_test([(5, 5), (7, 7)]).p_value, 1.0);
        assert_eq!(contingency_test([(3, 9)]).statistic, 0.0);
    }

    #[test]
    fn binomial_tails_match_scipy() {
        close(binomial_upper_tail(97, 100, 0.95), 0.257_838_659_116_015_8);
        close(binomial_lower_tail(2, 100, 0.05), 0.118_262_981_185_120_4);
        close(binomial_upper_tail(20, 100, 0.15), 0.106_544_256_480_298_97);
        assert_eq!(binomial_upper_tail(0, 10, 0.3), 1.0);
    }

    #[test]
    fn wilson_bound_and_fit_match_python() {
        close(wilson_lower_bound(8, 10, Z_95), 0.490_162_471_536_641_8);
        close(wilson_lower_bound(199, 199, Z_95), 0.981_061_766_943_364_9);
        close(wilson_lower_bound(10, 20, Z_95), 0.299_298_008_198_212_34);
        assert_eq!(wilson_lower_bound(0, 0, Z_95), 0.0);
        let ys = [2.0, 4.0, 3.0, 6.0, 8.0, 7.0, 9.0, 12.0];
        let points: Vec<(f64, f64)> = ys.iter().enumerate().map(|(i, &y)| (i as f64, y)).collect();
        let fit = linear_fit(&points).expect("fit");
        close(fit.slope, 1.297_619_047_619_047_2);
        close(fit.intercept, 1.833_333_333_333_332);
        close(fit.r_squared, 0.908_125_047_771_917_8);
        assert!(linear_fit(&points[..1]).is_none());
    }
}

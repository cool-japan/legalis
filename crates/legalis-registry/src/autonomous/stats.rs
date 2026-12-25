//! The statistics behind [`super::CapacityPlanner`] and
//! [`super::IntrusionDetector`]: ordinary least squares with Student-t
//! intervals, and robust location / scale (median, MAD).
//!
//! Sources:
//! - Student's t distribution through the regularized incomplete beta
//!   function: F(t; ν) = 1 − ½·I_{ν/(ν+t²)}(ν/2, ½) for t ≥ 0
//!   (Abramowitz & Stegun 26.7.1 with 26.5.27). I_x(a, b) is evaluated with
//!   the continued fraction of A&S 26.5.8 by the modified Lentz method
//!   (Press et al., *Numerical Recipes*, 3rd ed., §6.4), ln Γ with the
//!   Lanczos approximation (g = 7, nine coefficients; Godfrey's set).
//! - Ordinary least squares, the standard error of a new observation and
//!   the t test of the slope: Montgomery, Peck & Vining, *Introduction to
//!   Linear Regression Analysis*, 5th ed., §2.3–2.4.
//! - The modified z-score 0.6745·(x − median)/MAD and its threshold 3.5:
//!   Iglewicz & Hoaglin, *How to Detect and Handle Outliers* (ASQC, 1993).

/// Lanczos coefficients for g = 7, n = 9.
const LANCZOS: [f64; 9] = [
    0.999_999_999_999_809_9,
    676.520_368_121_885_1,
    -1_259.139_216_722_402_8,
    771.323_428_777_653_1,
    -176.615_029_162_140_6,
    12.507_343_278_686_905,
    -0.138_571_095_265_720_12,
    9.984_369_578_019_572e-6,
    1.505_632_735_149_311_6e-7,
];

/// ln Γ(x) for x > 0.
pub(crate) fn ln_gamma(x: f64) -> f64 {
    if x < 0.5 {
        // Reflection: Γ(x)Γ(1−x) = π / sin(πx).
        let pi = std::f64::consts::PI;
        return (pi / (pi * x).sin()).ln() - ln_gamma(1.0 - x);
    }
    let x = x - 1.0;
    let mut sum = LANCZOS[0];
    for (i, c) in LANCZOS.iter().enumerate().skip(1) {
        sum += c / (x + i as f64);
    }
    let t = x + 7.5;
    0.5 * (2.0 * std::f64::consts::PI).ln() + (x + 0.5) * t.ln() - t + sum.ln()
}

/// The continued fraction of the incomplete beta function (modified Lentz).
fn beta_continued_fraction(a: f64, b: f64, x: f64) -> f64 {
    const MAX_ITERATIONS: usize = 500;
    const EPS: f64 = 1e-15;
    const TINY: f64 = 1e-300;
    let qab = a + b;
    let qap = a + 1.0;
    let qam = a - 1.0;
    let mut c = 1.0;
    let mut d = 1.0 - qab * x / qap;
    if d.abs() < TINY {
        d = TINY;
    }
    d = 1.0 / d;
    let mut h = d;
    for m in 1..=MAX_ITERATIONS {
        let m = m as f64;
        let m2 = 2.0 * m;
        let aa = m * (b - m) * x / ((qam + m2) * (a + m2));
        d = 1.0 + aa * d;
        if d.abs() < TINY {
            d = TINY;
        }
        c = 1.0 + aa / c;
        if c.abs() < TINY {
            c = TINY;
        }
        d = 1.0 / d;
        h *= d * c;
        let aa = -(a + m) * (qab + m) * x / ((a + m2) * (qap + m2));
        d = 1.0 + aa * d;
        if d.abs() < TINY {
            d = TINY;
        }
        c = 1.0 + aa / c;
        if c.abs() < TINY {
            c = TINY;
        }
        d = 1.0 / d;
        let delta = d * c;
        h *= delta;
        if (delta - 1.0).abs() < EPS {
            break;
        }
    }
    h
}

/// The regularized incomplete beta function I_x(a, b), a, b > 0,
/// 0 ≤ x ≤ 1.
pub(crate) fn regularized_beta(a: f64, b: f64, x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let ln_front = ln_gamma(a + b) - ln_gamma(a) - ln_gamma(b) + a * x.ln() + b * (1.0 - x).ln();
    let front = ln_front.exp();
    if x < (a + 1.0) / (a + b + 2.0) {
        front * beta_continued_fraction(a, b, x) / a
    } else {
        1.0 - front * beta_continued_fraction(b, a, 1.0 - x) / b
    }
}

/// The cumulative distribution function of Student's t with `dof` degrees
/// of freedom.
pub(crate) fn student_t_cdf(t: f64, dof: f64) -> f64 {
    if t.is_nan() || dof.is_nan() || dof <= 0.0 {
        return f64::NAN;
    }
    if t.is_infinite() {
        return if t > 0.0 { 1.0 } else { 0.0 };
    }
    let tail = 0.5 * regularized_beta(dof / 2.0, 0.5, dof / (dof + t * t));
    if t >= 0.0 { 1.0 - tail } else { tail }
}

/// The `p` quantile of Student's t with `dof` degrees of freedom
/// (0 < p < 1), by bisection on the CDF.
pub(crate) fn student_t_quantile(p: f64, dof: f64) -> f64 {
    if !(p > 0.0 && p < 1.0) || dof.is_nan() || dof <= 0.0 {
        return f64::NAN;
    }
    if (p - 0.5).abs() < f64::EPSILON {
        return 0.0;
    }
    let (mut lo, mut hi) = (-1.0_f64, 1.0_f64);
    while student_t_cdf(lo, dof) > p {
        lo *= 2.0;
        if lo < -1e12 {
            return f64::NEG_INFINITY;
        }
    }
    while student_t_cdf(hi, dof) < p {
        hi *= 2.0;
        if hi > 1e12 {
            return f64::INFINITY;
        }
    }
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if student_t_cdf(mid, dof) < p {
            lo = mid;
        } else {
            hi = mid;
        }
        if hi - lo <= 1e-12 * hi.abs().max(1.0) {
            break;
        }
    }
    0.5 * (lo + hi)
}

/// A fitted line y = intercept + slope·x with its residual statistics.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LinearFit {
    pub(crate) intercept: f64,
    pub(crate) slope: f64,
    /// Number of observations.
    pub(crate) n: usize,
    /// Mean of x.
    pub(crate) mean_x: f64,
    /// Σ (x − x̄)².
    pub(crate) sxx: f64,
    /// Residual standard deviation √(SSE / (n − 2)).
    pub(crate) residual_std: f64,
}

impl LinearFit {
    /// Least-squares fit of `points`; `None` for fewer than three points
    /// or when every x is the same.
    pub(crate) fn fit(points: &[(f64, f64)]) -> Option<Self> {
        let n = points.len();
        if n < 3 {
            return None;
        }
        let nf = n as f64;
        let mean_x = points.iter().map(|p| p.0).sum::<f64>() / nf;
        let mean_y = points.iter().map(|p| p.1).sum::<f64>() / nf;
        let sxx: f64 = points.iter().map(|p| (p.0 - mean_x).powi(2)).sum();
        let sxy: f64 = points.iter().map(|p| (p.0 - mean_x) * (p.1 - mean_y)).sum();
        if !sxx.is_finite() || sxx <= 0.0 {
            return None;
        }
        let slope = sxy / sxx;
        let intercept = mean_y - slope * mean_x;
        let sse: f64 = points
            .iter()
            .map(|p| (p.1 - intercept - slope * p.0).powi(2))
            .sum();
        let residual_std = (sse / (nf - 2.0)).max(0.0).sqrt();
        Some(Self {
            intercept,
            slope,
            n,
            mean_x,
            sxx,
            residual_std,
        })
    }

    /// Residual degrees of freedom, n − 2.
    pub(crate) fn dof(&self) -> f64 {
        self.n as f64 - 2.0
    }

    /// The fitted value at `x`.
    pub(crate) fn predict(&self, x: f64) -> f64 {
        self.intercept + self.slope * x
    }

    /// Standard error of a new observation at `x`:
    /// s·√(1 + 1/n + (x − x̄)²/Sxx).
    pub(crate) fn prediction_std_error(&self, x: f64) -> f64 {
        self.residual_std
            * (1.0 + 1.0 / self.n as f64 + (x - self.mean_x).powi(2) / self.sxx).sqrt()
    }

    /// Standard error of the slope, s / √Sxx.
    pub(crate) fn slope_std_error(&self) -> f64 {
        self.residual_std / self.sxx.sqrt()
    }
}

/// The median of `values` (which must be non-empty and free of NaN).
pub(crate) fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let n = values.len();
    if n == 0 {
        return f64::NAN;
    }
    if n % 2 == 1 {
        values[n / 2]
    } else {
        0.5 * (values[n / 2 - 1] + values[n / 2])
    }
}

/// Robust location and scale of a sample: median, median absolute
/// deviation and mean absolute deviation around the median.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RobustScale {
    pub(crate) median: f64,
    pub(crate) mad: f64,
    pub(crate) mean_ad: f64,
}

impl RobustScale {
    /// The robust scale of the finite values of `values`.
    pub(crate) fn of(values: &[f64]) -> Self {
        let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
        let med = median(&mut sorted);
        let mut deviations: Vec<f64> = sorted.iter().map(|v| (v - med).abs()).collect();
        let mean_ad = if deviations.is_empty() {
            f64::NAN
        } else {
            deviations.iter().sum::<f64>() / deviations.len() as f64
        };
        let mad = median(&mut deviations);
        Self {
            median: med,
            mad,
            mean_ad,
        }
    }

    /// The modified z-score of `x`: Iglewicz–Hoaglin 0.6745·(x − median)/MAD.
    /// When more than half the sample equals the median (MAD = 0), the
    /// usual fallback (x − median)/(1.253314·MeanAD) is used (1.253314 =
    /// √(π/2) makes MeanAD consistent with σ for normal data); when every
    /// value equals the median, a value equal to it scores 0 and any other
    /// value is infinitely far.
    pub(crate) fn modified_z_score(&self, x: f64) -> f64 {
        let deviation = x - self.median;
        if self.mad > 0.0 {
            0.6745 * deviation / self.mad
        } else if self.mean_ad > 0.0 {
            deviation / (1.253_314 * self.mean_ad)
        } else if deviation == 0.0 {
            0.0
        } else {
            deviation.signum() * f64::INFINITY
        }
    }
}

/// The threshold above which Iglewicz and Hoaglin label a modified z-score
/// an outlier.
pub(crate) const MODIFIED_Z_OUTLIER: f64 = 3.5;

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol
    }

    // Reference values: printed t tables (two-sided 95 %) and SciPy 1.17
    // (`scipy.stats.t.cdf`, `scipy.special.betainc`, `math.lgamma`).
    #[test]
    fn t_quantiles_match_the_printed_table() {
        for (dof, expected) in [
            (1.0, 12.706),
            (2.0, 4.303),
            (5.0, 2.571),
            (10.0, 2.228),
            (30.0, 2.042),
            (120.0, 1.980),
        ] {
            let q = student_t_quantile(0.975, dof);
            assert!(close(q, expected, 5e-4), "dof {dof}: {q}");
        }
        assert!(close(student_t_quantile(0.025, 10.0), -2.228, 5e-4));
    }

    #[test]
    fn t_cdf_and_incomplete_beta_match_scipy() {
        assert!(close(
            student_t_cdf(2.0, 5.0),
            0.949_030_260_585_070_7,
            1e-12
        ));
        assert!(close(
            student_t_cdf(-1.3, 3.0),
            0.142_233_754_363_948_53,
            1e-12
        ));
        assert!(close(student_t_cdf(0.0, 7.0), 0.5, 1e-15));
        assert!(close(
            regularized_beta(2.5, 0.5, 0.3),
            0.018_927_124_071_945_65,
            1e-12
        ));
        assert!(close(ln_gamma(4.5), 2.453_736_570_842_443_2, 1e-12));
        assert!(close(ln_gamma(0.3), 1.095_797_994_818_075_4, 1e-12));
    }

    #[test]
    fn least_squares_matches_hand_computation() {
        // y = 1 + 2x exactly at x = 0..4, plus one point off the line:
        // x̄ = 2, Sxx = 10, values from numpy.polyfit.
        let points = [(0.0, 1.0), (1.0, 3.0), (2.0, 5.0), (3.0, 7.0), (4.0, 10.0)];
        let fit = LinearFit::fit(&points).unwrap_or_else(|| panic!("fit"));
        assert!(close(fit.slope, 2.2, 1e-12));
        assert!(close(fit.intercept, 0.8, 1e-12));
        // SSE = 0.4 over 3 dof (numpy).
        assert!(close(fit.residual_std, (0.4_f64 / 3.0).sqrt(), 1e-12));
        assert!(LinearFit::fit(&[(1.0, 1.0), (1.0, 2.0), (1.0, 3.0)]).is_none());
        assert!(LinearFit::fit(&[(1.0, 1.0), (2.0, 2.0)]).is_none());
    }

    #[test]
    fn robust_scale_and_modified_z() {
        let scale = RobustScale::of(&[1.0, 2.0, 3.0, 4.0, 100.0]);
        assert!(close(scale.median, 3.0, 0.0));
        assert!(close(scale.mad, 1.0, 0.0));
        assert!(close(scale.modified_z_score(100.0), 0.6745 * 97.0, 1e-12));
        // MAD = 0: MeanAD = 0.8, z = 4 / (1.253314 * 0.8).
        let tied = RobustScale::of(&[5.0, 5.0, 5.0, 5.0, 9.0]);
        assert!(close(tied.mad, 0.0, 0.0));
        assert!(close(
            tied.modified_z_score(9.0),
            3.989_423_241_103_187,
            1e-9
        ));
        let constant = RobustScale::of(&[5.0; 4]);
        assert_eq!(constant.modified_z_score(5.0), 0.0);
        assert!(constant.modified_z_score(6.0).is_infinite());
    }
}

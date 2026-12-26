//! The two special functions that the statistics of this crate need: the
//! regularized upper incomplete gamma function and, from it, the
//! complementary error function (tail probabilities of the chi-square and
//! the normal distribution).
//!
//! Method: the series and the continued fraction of W. H. Press et al.,
//! *Numerical Recipes*, section 6.2; logarithm of the gamma function by the
//! Lanczos approximation (g = 7, 9 terms).

use std::f64::consts::PI;

const ITERATIONS: usize = 10_000;
const TINY: f64 = 1e-300;

/// `ln Γ(x)` for `x > 0`.
fn ln_gamma(x: f64) -> f64 {
    const G: f64 = 7.0;
    const C: [f64; 9] = [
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
    if x < 0.5 {
        return (PI / (PI * x).sin()).ln() - ln_gamma(1.0 - x);
    }
    let x = x - 1.0;
    let mut sum = C[0];
    for (i, c) in C.iter().enumerate().skip(1) {
        sum += c / (x + i as f64);
    }
    let t = x + G + 0.5;
    0.5 * (2.0 * PI).ln() + (x + 0.5) * t.ln() - t + sum.ln()
}

/// `Q(a, x) = Γ(a, x) / Γ(a)` for `a > 0`, `x >= 0`; NaN outside.
pub(crate) fn gamma_q(a: f64, x: f64) -> f64 {
    if !(a > 0.0 && x >= 0.0) {
        return f64::NAN;
    }
    if x == 0.0 {
        return 1.0;
    }
    if x.is_infinite() {
        return 0.0;
    }
    let prefactor = (a * x.ln() - x - ln_gamma(a)).exp();
    if x < a + 1.0 {
        // Series for P(a, x).
        let (mut term, mut sum, mut n) = (1.0 / a, 1.0 / a, a);
        for _ in 0..ITERATIONS {
            n += 1.0;
            term *= x / n;
            sum += term;
            if term.abs() < sum.abs() * f64::EPSILON {
                break;
            }
        }
        (1.0 - sum * prefactor).clamp(0.0, 1.0)
    } else {
        // Continued fraction for Q(a, x), by the modified Lentz method.
        let mut b = x + 1.0 - a;
        let mut c = 1.0 / TINY;
        let mut d = 1.0 / b;
        let mut h = d;
        for i in 1..ITERATIONS {
            let an = -(i as f64) * (i as f64 - a);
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
            if (delta - 1.0).abs() < f64::EPSILON {
                break;
            }
        }
        (prefactor * h).clamp(0.0, 1.0)
    }
}

/// `erfc(|x|)`, the two-sided tail `P(|N(0, 1/2)| >= |x|)`.
pub(crate) fn erfc_abs(x: f64) -> f64 {
    gamma_q(0.5, x * x)
}

/// The probability that a standard normal variable is at least `|z|` away
/// from zero on either side.
pub(crate) fn two_sided_normal(z: f64) -> f64 {
    erfc_abs(z / std::f64::consts::SQRT_2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_reference_values() {
        // Python: math.erfc(x); chi-square tails from scipy-free closed forms
        // (df 2: exp(-x/2); df 4: exp(-x/2) * (1 + x/2)).
        for (x, expected) in [
            (0.1, 0.887_537_083_981_715_2),
            (1.0, 0.157_299_207_050_285_13),
            (2.5, 0.000_406_952_017_444_958_9),
            (5.0, 1.537_459_794_428_034_8e-12),
        ] {
            assert!((erfc_abs(x) / expected - 1.0).abs() < 1e-10, "{x}");
        }
        for x in [0.5, 3.0, 20.0] {
            let half: f64 = x / 2.0;
            assert!((gamma_q(1.0, half) / (-half).exp() - 1.0).abs() < 1e-12);
            let df4 = (-half).exp() * (1.0 + half);
            assert!((gamma_q(2.0, half) / df4 - 1.0).abs() < 1e-12);
        }
        assert!((two_sided_normal(1.959_963_984_540_054) - 0.05).abs() < 1e-12);
    }
}

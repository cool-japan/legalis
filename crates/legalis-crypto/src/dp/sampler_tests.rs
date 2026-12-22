//! Tests of the exact samplers: random-tape enumeration of small cases,
//! chi-square goodness of fit against the exact probability mass functions,
//! and a check that the sampler source contains no floating point.

use std::collections::{BTreeMap, BinaryHeap};

use num_bigint::BigUint;

use super::sampler::{
    RandomSource, bernoulli_exp, bernoulli_exp_big, bernoulli_ratio_big, discrete_gaussian,
    discrete_gaussian_big, discrete_laplace, discrete_laplace_big, uniform_below_bytes,
};
use crate::error::{CryptoError, Result};
use crate::rand::{DeterministicRng, SystemRandom};

/// A scripted source: returns the scripted choices, then fails with
/// `Internal("tape exhausted")` and records the bound it was asked for.
struct Tape {
    script: Vec<u64>,
    pos: usize,
    asked: Option<u64>,
}

impl RandomSource for Tape {
    fn uniform_below(&mut self, bound: &BigUint) -> Result<BigUint> {
        let b = u64::try_from(bound).map_err(|_| CryptoError::Internal { context: "big" })?;
        if let Some(&v) = self.script.get(self.pos) {
            assert!(v < b, "scripted value out of range");
            self.pos += 1;
            Ok(BigUint::from(v))
        } else {
            self.asked = Some(b);
            Err(CryptoError::Internal {
                context: "tape exhausted",
            })
        }
    }
}

/// Explores the decision tree of `f`, heaviest unexplored path first.
/// Returns the exact probability mass (as f64) of every outcome reached
/// within `max_nodes` runs, and the mass that is still unresolved.
fn enumerate<T: Ord + Clone>(
    max_nodes: usize,
    f: impl Fn(&mut Tape) -> Result<T>,
) -> (BTreeMap<T, f64>, f64) {
    #[derive(PartialEq)]
    struct Node(f64, Vec<u64>);
    impl Eq for Node {}
    impl PartialOrd for Node {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }
    impl Ord for Node {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            self.0.total_cmp(&other.0)
        }
    }
    let mut out = BTreeMap::new();
    let mut heap = BinaryHeap::from([Node(1.0, Vec::new())]);
    let mut runs = 0;
    while runs < max_nodes {
        let Some(Node(weight, script)) = heap.pop() else {
            break;
        };
        runs += 1;
        let mut tape = Tape {
            script: script.clone(),
            pos: 0,
            asked: None,
        };
        match f(&mut tape) {
            Ok(v) => *out.entry(v).or_insert(0.0) += weight,
            Err(_) => {
                let bound = tape.asked.expect("only the tape fails");
                for v in 0..bound {
                    let mut next = script.clone();
                    next.push(v);
                    #[allow(clippy::cast_precision_loss)]
                    heap.push(Node(weight / bound as f64, next));
                }
            }
        }
    }
    let unresolved = heap.iter().map(|n| n.0).sum();
    (out, unresolved)
}

fn big(v: u64) -> BigUint {
    BigUint::from(v)
}

#[test]
fn bernoulli_ratio_is_exact_by_enumeration() {
    for (n, d) in [(0u64, 1u64), (1, 1), (1, 3), (2, 3), (5, 7), (3, 10)] {
        let (mass, unresolved) = enumerate(1000, |t| bernoulli_ratio_big(t, &big(n), &big(d)));
        assert_eq!(unresolved, 0.0);
        #[allow(clippy::cast_precision_loss)]
        let p = n as f64 / d as f64;
        assert!((mass.get(&true).copied().unwrap_or(0.0) - p).abs() < 1e-15);
        assert!((mass.get(&false).copied().unwrap_or(0.0) - (1.0 - p)).abs() < 1e-15);
    }
}

#[test]
fn bernoulli_exp_brackets_the_exact_probability() {
    // The tree of Algorithm 1 is infinite; the mass resolved within the
    // node budget gives lower bounds on P(1) and P(0), so e^-γ must lie in
    // [P1, 1 - P0], and the bracket must be narrow.
    for (n, d) in [(0u64, 1u64), (1, 2), (1, 1), (3, 2), (7, 3), (5, 1)] {
        let (mass, unresolved) = enumerate(20_000, |t| bernoulli_exp_big(t, &big(n), &big(d)));
        let p1 = mass.get(&true).copied().unwrap_or(0.0);
        let p0 = mass.get(&false).copied().unwrap_or(0.0);
        #[allow(clippy::cast_precision_loss)]
        let exact = (-(n as f64) / d as f64).exp();
        assert!(p1 <= exact + 1e-12 && exact <= 1.0 - p0 + 1e-12, "{n}/{d}");
        assert!(unresolved < 5e-4, "{n}/{d}: {unresolved}");
    }
}

#[test]
fn discrete_laplace_small_case_by_enumeration() {
    // Lap_Z(t/s) with t = 2, s = 1: P(y) = (1 - q)/(1 + q) q^|y|, q = e^-1/2.
    let (mass, unresolved) = enumerate(200_000, |t| discrete_laplace_big(t, &big(1), &big(2)));
    let q = (-0.5f64).exp();
    for y in -2i128..=2 {
        #[allow(clippy::cast_precision_loss)]
        let p = (1.0 - q) / (1.0 + q) * q.powi(i32::try_from(y.abs()).unwrap_or(0));
        let got = mass.get(&y).copied().unwrap_or(0.0);
        assert!(
            got <= p + 1e-12 && p <= got + unresolved + 1e-12,
            "y={y} got={got} p={p}"
        );
    }
    assert!(unresolved < 0.08, "{unresolved}");
}

#[test]
fn discrete_gaussian_small_case_by_enumeration() {
    // N_Z(0, 1/2): P(y) = e^(-y^2) / Z, Z = sum e^(-k^2) = 1.7726372...
    let (mass, unresolved) = enumerate(200_000, |t| discrete_gaussian_big(t, &big(1), &big(2)));
    let z: f64 = (-20i32..=20).map(|k| (-f64::from(k * k)).exp()).sum();
    for y in -2i128..=2 {
        let p = (-f64::from(i32::try_from(y * y).unwrap_or(0))).exp() / z;
        let got = mass.get(&y).copied().unwrap_or(0.0);
        assert!(
            got <= p + 1e-12 && p <= got + unresolved + 1e-12,
            "y={y} got={got} p={p}"
        );
    }
    // Algorithm 3 nests Algorithm 1 inside Algorithm 2 with growing
    // denominators, so the tree resolves slowly: about three quarters of
    // the mass within the node budget. The bracket above is still exact;
    // the chi-square test below checks the whole distribution.
    assert!(unresolved < 0.3, "{unresolved}");
}

#[test]
fn byte_level_uniform_sampler_is_uniform_by_enumeration() {
    // One byte, masked to the bit length of the bound, rejection above it:
    // every accepted value has the same number of preimages.
    for bound in [1u8, 2, 3, 5, 6, 7, 100, 200, 255] {
        let mut counts = vec![0u32; usize::from(bound)];
        for byte in 0..=255u8 {
            let mut src = vec![byte];
            if let Ok(v) = uniform_below_bytes(
                &mut |buf: &mut [u8]| {
                    if src.is_empty() {
                        return Err(CryptoError::Internal { context: "tape" });
                    }
                    buf.copy_from_slice(&src[..buf.len()]);
                    src.clear();
                    Ok(())
                },
                &big(u64::from(bound)),
            ) {
                counts[usize::try_from(u64::try_from(&v).unwrap()).unwrap()] += 1;
            }
        }
        assert!(
            counts.iter().all(|&c| c == counts[0] && c > 0),
            "{bound}: {counts:?}"
        );
    }
}

/// Wilson-Hilferty approximation of the chi-square quantile for
/// significance 0.001 (z = 3.0902).
fn chi_square_critical(df: usize) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let k = df as f64;
    let z = 3.0902;
    k * (1.0 - 2.0 / (9.0 * k) + z * (2.0 / (9.0 * k)).sqrt()).powi(3)
}

/// Chi-square statistic of `samples` against `pmf`, pooling the tails so
/// that every expected count is at least 20.
fn chi_square(samples: &[i128], pmf: impl Fn(i128) -> f64, range: i128) -> (f64, usize) {
    #[allow(clippy::cast_precision_loss)]
    let n = samples.len() as f64;
    let mut bins: Vec<(i128, i128, f64, f64)> = Vec::new(); // lo, hi, expected, observed
    let mut lo = -range;
    let mut acc = 0.0;
    let mut tail_low = (0..10_000).map(|k| pmf(-range - 1 - k)).sum::<f64>();
    for y in -range..=range {
        acc += pmf(y) + tail_low;
        tail_low = 0.0;
        if acc * n >= 20.0 || y == range {
            bins.push((lo, y, acc, 0.0));
            lo = y + 1;
            acc = 0.0;
        }
    }
    let tail_high: f64 = (1..10_000).map(|k| pmf(range + k)).sum();
    if let Some(last) = bins.last_mut() {
        last.2 += tail_high;
        last.1 = i128::MAX;
    }
    if let Some(first) = bins.first_mut() {
        first.0 = i128::MIN;
    }
    for &s in samples {
        for b in &mut bins {
            if s >= b.0 && s <= b.1 {
                b.3 += 1.0;
                break;
            }
        }
    }
    let stat = bins
        .iter()
        .map(|b| (b.3 - b.2 * n).powi(2) / (b.2 * n))
        .sum::<f64>();
    (stat, bins.len() - 1)
}

#[test]
fn discrete_laplace_chi_square_fixed_seed() {
    // Lap_Z(3/2), 20 000 samples, significance 0.001, fixed seed.
    let mut rng = DeterministicRng::from_seed([11; 32]);
    let samples: Vec<i128> = (0..20_000)
        .map(|_| discrete_laplace(&mut rng, 3, 2).unwrap())
        .collect();
    let tau: f64 = 1.5;
    let q = (-1.0 / tau).exp();
    #[allow(clippy::cast_precision_loss)]
    let pmf = |y: i128| (1.0 - q) / (1.0 + q) * q.powf(y.abs() as f64);
    let (stat, df) = chi_square(&samples, pmf, 12);
    assert!(stat < chi_square_critical(df), "chi2 = {stat}, df = {df}");
}

#[test]
fn discrete_gaussian_chi_square_fixed_seed() {
    // N_Z(0, 9/2), 20 000 samples, significance 0.001, fixed seed.
    let mut rng = DeterministicRng::from_seed([12; 32]);
    let samples: Vec<i128> = (0..20_000)
        .map(|_| discrete_gaussian(&mut rng, 9, 2).unwrap())
        .collect();
    let sigma2 = 4.5f64;
    #[allow(clippy::cast_precision_loss)]
    let w = |y: i128| (-((y * y) as f64) / (2.0 * sigma2)).exp();
    let z: f64 = (-200..=200).map(w).sum();
    let (stat, df) = chi_square(&samples, |y| w(y) / z, 8);
    assert!(stat < chi_square_critical(df), "chi2 = {stat}, df = {df}");
    // Mean 0 and variance below sigma^2 (CKS20 Corollary 17).
    #[allow(clippy::cast_precision_loss)]
    let var = samples.iter().map(|&s| (s * s) as f64).sum::<f64>() / samples.len() as f64;
    assert!((var - sigma2).abs() < 0.25, "{var}");
}

#[test]
fn discrete_gaussian_small_sigma_and_large_sigma() {
    let mut rng = DeterministicRng::from_seed([13; 32]);
    // sigma^2 = 1/100: almost always 0 (P(0) > 0.999999).
    for _ in 0..200 {
        assert_eq!(discrete_gaussian(&mut rng, 1, 100).unwrap(), 0);
    }
    // sigma = 10^9: values of that order, sign balanced.
    let xs: Vec<i128> = (0..400)
        .map(|_| discrete_gaussian(&mut rng, 1_000_000_000_000_000_000, 1).unwrap())
        .collect();
    let pos = xs.iter().filter(|&&x| x > 0).count();
    assert!((140..260).contains(&pos), "{pos}");
    assert!(xs.iter().any(|&x| x.abs() > 100_000_000));
    assert!(xs.iter().all(|&x| x.abs() < 10_000_000_000));
}

#[test]
fn bernoulli_exp_public_frequency() {
    let mut rng = DeterministicRng::from_seed([14; 32]);
    // e^-(7/4) = 0.17377; 20 000 draws, 5 standard deviations = 0.0134.
    let hits = (0..20_000)
        .filter(|_| bernoulli_exp(&mut rng, 7, 4).unwrap())
        .count();
    #[allow(clippy::cast_precision_loss)]
    let f = hits as f64 / 20_000.0;
    assert!((f - (-1.75f64).exp()).abs() < 0.0134, "{f}");
}

#[test]
fn parameters_are_validated() {
    let mut rng = SystemRandom;
    assert!(discrete_laplace(&mut rng, 0, 1).unwrap_err().is_malformed());
    assert!(discrete_laplace(&mut rng, 1, 0).unwrap_err().is_malformed());
    assert!(
        discrete_gaussian(&mut rng, 0, 1)
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        discrete_gaussian(&mut rng, 1, 0)
            .unwrap_err()
            .is_malformed()
    );
    assert!(bernoulli_exp(&mut rng, 1, 0).unwrap_err().is_malformed());
}

#[test]
fn determinism_under_a_seed_and_not_under_the_csprng() {
    let draw = |rng: &mut dyn crate::rand::SecureRandom| -> Vec<i128> {
        (0..64)
            .map(|_| discrete_gaussian(rng, 1000, 1).unwrap())
            .collect()
    };
    let a = draw(&mut DeterministicRng::from_seed([5; 32]));
    let b = draw(&mut DeterministicRng::from_seed([5; 32]));
    assert_eq!(a, b);
    let c = draw(&mut SystemRandom);
    let d = draw(&mut SystemRandom);
    assert_ne!(c, d);
}

#[test]
fn sampler_source_contains_no_floating_point() {
    // The lint `clippy::float_arithmetic` is denied in the file; this test
    // also refuses any mention of a float type or literal in its code.
    let source = include_str!("sampler.rs");
    let code: String = source
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for token in ["f32", "f64", "as_f", "powf", ".exp(", ".ln(", ".sqrt("] {
        assert!(!code.contains(token), "sampler.rs mentions {token}");
    }
    let float_literal = code
        .as_bytes()
        .windows(3)
        .any(|w| w[0].is_ascii_digit() && w[1] == b'.' && w[2].is_ascii_digit());
    assert!(!float_literal, "sampler.rs contains a float literal");
    assert!(
        source.contains("#![deny(clippy::float_arithmetic)]")
            || source.contains("deny(clippy::float_arithmetic")
    );
}

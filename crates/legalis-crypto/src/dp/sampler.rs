//! Exact samplers for the discrete Laplace and discrete Gaussian
//! distributions (Canonne, Kamath and Steinke, "The Discrete Gaussian for
//! Differential Privacy", NeurIPS 2020, arXiv:2004.00010, Section 5).
//!
//! Every quantity in this file is an integer or a ratio of integers; there
//! is no floating point anywhere on the sampling path (enforced by the lint
//! below and by a test that scans this file). Randomness is consumed only
//! as uniform integers below a bound, drawn by rejection from the crate's
//! CSPRNG ([`crate::rand::SecureRandom`]).
//!
//! * [`bernoulli_exp`]: Bernoulli(exp(−γ)) for rational γ ≥ 0
//!   (Algorithm 1, after von Neumann).
//! * [`discrete_laplace`]: `Lap_Z(t/s)`, `P[Y = y] ∝ exp(−|y|·s/t)`
//!   (Algorithm 2).
//! * [`discrete_gaussian`]: `N_Z(0, σ²)`, `P[Y = y] ∝ exp(−y²/(2σ²))`
//!   (Algorithm 3).
//!
//! The running time depends on the random draws and on the output (it is
//! constant only in expectation); see the security model of [`crate::dp`].
//!
//! # Example
//!
//! ```
//! use legalis_crypto::dp::sampler::{discrete_gaussian, discrete_laplace};
//! use legalis_crypto::rand::SystemRandom;
//!
//! let mut rng = SystemRandom;
//! let noise = discrete_laplace(&mut rng, 10, 1)?; // scale 10
//! let g = discrete_gaussian(&mut rng, 25, 1)?; // sigma^2 = 25
//! # let _ = (noise, g);
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```
#![deny(clippy::float_arithmetic)]

use num_bigint::BigUint;

use crate::error::{CryptoError, Result};
use crate::rand::SecureRandom;

/// Largest numerator or denominator of a sampler parameter, in bits. The
/// arithmetic is exact at any size; the bound only keeps the cost of one
/// sample predictable.
pub const MAX_PARAMETER_BITS: u64 = 512;

/// Where the samplers get their randomness: uniform integers below a
/// bound. Crate-private so tests can script the random tape.
pub(crate) trait RandomSource {
    /// A uniform integer in `[0, bound)`; `bound` is at least 1.
    fn uniform_below(&mut self, bound: &BigUint) -> Result<BigUint>;
}

/// Adapter from the crate's CSPRNG.
pub(crate) struct CsprngSource<'a>(pub(crate) &'a mut dyn SecureRandom);

impl RandomSource for CsprngSource<'_> {
    fn uniform_below(&mut self, bound: &BigUint) -> Result<BigUint> {
        uniform_below_bytes(&mut |buf: &mut [u8]| self.0.fill_bytes(buf), bound)
    }
}

/// Uniform integer in `[0, bound)` by rejection: draw `⌈bits/8⌉` bytes,
/// clear the bits above the bit length of `bound - 1`, retry until the
/// value is below `bound`. A bound of 1 consumes no randomness. Each
/// attempt succeeds with probability above one half.
pub(crate) fn uniform_below_bytes(
    fill: &mut dyn FnMut(&mut [u8]) -> Result<()>,
    bound: &BigUint,
) -> Result<BigUint> {
    if *bound == BigUint::ZERO {
        return Err(CryptoError::Internal {
            context: "uniform sampler with an empty range",
        });
    }
    let one = BigUint::from(1u8);
    if *bound == one {
        return Ok(BigUint::ZERO);
    }
    let top = bound - &one;
    let bits = top.bits();
    let len = usize::try_from(bits.div_ceil(8))
        .map_err(|_| CryptoError::limit("uniform sampler bound"))?;
    let excess = len * 8 - usize::try_from(bits).map_err(|_| CryptoError::limit("bits"))?;
    let mask = 0xffu8 >> excess;
    let mut buf = vec![0u8; len];
    loop {
        fill(&mut buf)?;
        buf[0] &= mask;
        let candidate = BigUint::from_bytes_be(&buf);
        if candidate < *bound {
            return Ok(candidate);
        }
    }
}

/// Bernoulli(n/d) for `0 ≤ n ≤ d`, `d ≥ 1`: a uniform draw `D < d` and the
/// answer `D < n`.
pub(crate) fn bernoulli_ratio_big<R: RandomSource + ?Sized>(
    rng: &mut R,
    n: &BigUint,
    d: &BigUint,
) -> Result<bool> {
    Ok(rng.uniform_below(d)? < *n)
}

/// Bernoulli(exp(−n/d)) for `n ≥ 0`, `d ≥ 1` (CKS20 Algorithm 1).
pub(crate) fn bernoulli_exp_big<R: RandomSource + ?Sized>(
    rng: &mut R,
    n: &BigUint,
    d: &BigUint,
) -> Result<bool> {
    if n <= d {
        // γ ∈ [0, 1]: K ← 1; while Bernoulli(γ/K) = 1, K ← K + 1;
        // return K odd.
        let mut k = BigUint::from(1u8);
        loop {
            let denominator = d * &k;
            if !bernoulli_ratio_big(rng, n, &denominator)? {
                break;
            }
            k += 1u8;
        }
        return Ok(k.bit(0));
    }
    // γ > 1: ⌊γ⌋ draws of Bernoulli(exp(−1)), stopping at the first 0,
    // then Bernoulli(exp(−(γ − ⌊γ⌋))).
    let whole = n / d;
    let one = BigUint::from(1u8);
    let mut done = BigUint::ZERO;
    while done < whole {
        if !bernoulli_exp_big(rng, &one, &one)? {
            return Ok(false);
        }
        done += 1u8;
    }
    let rest = n - &whole * d;
    bernoulli_exp_big(rng, &rest, d)
}

/// Discrete Laplace `Lap_Z(t/s)` for `s, t ≥ 1` (CKS20 Algorithm 2).
pub(crate) fn discrete_laplace_big<R: RandomSource + ?Sized>(
    rng: &mut R,
    s: &BigUint,
    t: &BigUint,
) -> Result<i128> {
    let one = BigUint::from(1u8);
    let two = BigUint::from(2u8);
    loop {
        let u = rng.uniform_below(t)?;
        if !bernoulli_exp_big(rng, &u, t)? {
            continue;
        }
        let mut v = BigUint::ZERO;
        while bernoulli_exp_big(rng, &one, &one)? {
            v += 1u8;
        }
        let x = u + t * v;
        let y = x / s;
        let negative = bernoulli_ratio_big(rng, &one, &two)?;
        if negative && y == BigUint::ZERO {
            continue;
        }
        return signed(negative, &y);
    }
}

/// Discrete Gaussian `N_Z(0, σ²)` for `σ² = num/den > 0` (CKS20
/// Algorithm 3): `t = ⌊σ⌋ + 1`; draw `Y ~ Lap_Z(t)` and accept it with
/// probability `exp(−(|Y| − σ²/t)² / (2σ²))`.
pub(crate) fn discrete_gaussian_big<R: RandomSource + ?Sized>(
    rng: &mut R,
    num: &BigUint,
    den: &BigUint,
) -> Result<i128> {
    let one = BigUint::from(1u8);
    // ⌊σ⌋ = ⌊√⌊σ²⌋⌋ (the integer square root of the integer part).
    let t = integer_square_root(&(num / den)) + &one;
    // γ = (|Y|·t·den − num)² / (2·num·t²·den).
    let gamma_den = BigUint::from(2u8) * num * &t * &t * den;
    loop {
        let y = discrete_laplace_big(rng, &one, &t)?;
        let magnitude = BigUint::from(y.unsigned_abs());
        let a = &magnitude * &t * den;
        let diff = if a >= *num { a - num } else { num - a };
        let gamma_num = &diff * &diff;
        if bernoulli_exp_big(rng, &gamma_num, &gamma_den)? {
            return Ok(y);
        }
    }
}

/// `⌊√n⌋` by Newton's iteration on integers.
pub(crate) fn integer_square_root(n: &BigUint) -> BigUint {
    if *n < BigUint::from(2u8) {
        return n.clone();
    }
    // Start above the root: 2^⌈bits/2⌉.
    let mut x = BigUint::from(1u8) << n.bits().div_ceil(2);
    loop {
        let y = (&x + n / &x) >> 1u8;
        if y >= x {
            return x;
        }
        x = y;
    }
}

fn signed(negative: bool, magnitude: &BigUint) -> Result<i128> {
    let m = i128::try_from(magnitude)
        .map_err(|_| CryptoError::limit("sample does not fit in 128 bits"))?;
    Ok(if negative { -m } else { m })
}

fn check_ratio(what: &'static str, n: u128, d: u128, allow_zero: bool) -> Result<()> {
    if d == 0 || (!allow_zero && n == 0) {
        return Err(CryptoError::malformed(
            what,
            "parameters must be positive integers",
        ));
    }
    Ok(())
}

fn check_big(what: &'static str, values: &[&BigUint]) -> Result<()> {
    if values.iter().any(|v| v.bits() > MAX_PARAMETER_BITS) {
        return Err(CryptoError::limit(what));
    }
    Ok(())
}

/// One sample of Bernoulli(exp(−n/d)), exactly.
///
/// # Errors
///
/// [`CryptoError::Malformed`] when `d = 0`;
/// [`CryptoError::RandomnessUnavailable`].
pub fn bernoulli_exp(rng: &mut dyn SecureRandom, n: u128, d: u128) -> Result<bool> {
    check_ratio("Bernoulli(exp(-gamma)) parameter", n, d, true)?;
    bernoulli_exp_big(&mut CsprngSource(rng), &BigUint::from(n), &BigUint::from(d))
}

/// One sample of the discrete Laplace distribution with scale
/// `scale_num / scale_den`: `P[Y = y] ∝ exp(−|y|·scale_den/scale_num)`.
///
/// # Errors
///
/// [`CryptoError::Malformed`] unless both are positive;
/// [`CryptoError::RandomnessUnavailable`]; [`CryptoError::LimitExceeded`]
/// in the (astronomically unlikely) event that the sample does not fit in
/// an `i128`.
pub fn discrete_laplace(
    rng: &mut dyn SecureRandom,
    scale_num: u128,
    scale_den: u128,
) -> Result<i128> {
    check_ratio("discrete Laplace scale", scale_num, scale_den, false)?;
    discrete_laplace_big(
        &mut CsprngSource(rng),
        &BigUint::from(scale_den),
        &BigUint::from(scale_num),
    )
}

/// One sample of the discrete Gaussian distribution with
/// `σ² = sigma2_num / sigma2_den`: `P[Y = y] ∝ exp(−y²/(2σ²))`.
///
/// # Errors
///
/// As for [`discrete_laplace`].
pub fn discrete_gaussian(
    rng: &mut dyn SecureRandom,
    sigma2_num: u128,
    sigma2_den: u128,
) -> Result<i128> {
    check_ratio("discrete Gaussian variance", sigma2_num, sigma2_den, false)?;
    discrete_gaussian_big(
        &mut CsprngSource(rng),
        &BigUint::from(sigma2_num),
        &BigUint::from(sigma2_den),
    )
}

/// As [`discrete_laplace`] with arbitrary-size parameters (crate use).
pub(crate) fn discrete_laplace_ratio(
    rng: &mut dyn SecureRandom,
    scale_num: &BigUint,
    scale_den: &BigUint,
) -> Result<i128> {
    check_big("discrete Laplace scale", &[scale_num, scale_den])?;
    if *scale_num == BigUint::ZERO || *scale_den == BigUint::ZERO {
        return Err(CryptoError::malformed(
            "discrete Laplace scale",
            "parameters must be positive integers",
        ));
    }
    discrete_laplace_big(&mut CsprngSource(rng), scale_den, scale_num)
}

/// As [`discrete_gaussian`] with arbitrary-size parameters (crate use).
pub(crate) fn discrete_gaussian_ratio(
    rng: &mut dyn SecureRandom,
    sigma2_num: &BigUint,
    sigma2_den: &BigUint,
) -> Result<i128> {
    check_big("discrete Gaussian variance", &[sigma2_num, sigma2_den])?;
    if *sigma2_num == BigUint::ZERO || *sigma2_den == BigUint::ZERO {
        return Err(CryptoError::malformed(
            "discrete Gaussian variance",
            "parameters must be positive integers",
        ));
    }
    discrete_gaussian_big(&mut CsprngSource(rng), sigma2_num, sigma2_den)
}

/// As [`bernoulli_exp`] with arbitrary-size parameters (crate use).
pub(crate) fn bernoulli_exp_ratio(
    rng: &mut dyn SecureRandom,
    n: &BigUint,
    d: &BigUint,
) -> Result<bool> {
    check_big("Bernoulli(exp(-gamma)) parameter", &[n, d])?;
    bernoulli_exp_big(&mut CsprngSource(rng), n, d)
}

/// Bernoulli(1/2) from the CSPRNG (crate use).
pub(crate) fn fair_coin(rng: &mut dyn SecureRandom) -> Result<bool> {
    bernoulli_ratio_big(
        &mut CsprngSource(rng),
        &BigUint::from(1u8),
        &BigUint::from(2u8),
    )
}

/// A uniform index in `[0, bound)` from the CSPRNG (crate use).
pub(crate) fn uniform_index(rng: &mut dyn SecureRandom, bound: usize) -> Result<usize> {
    let v = CsprngSource(rng).uniform_below(&BigUint::from(bound))?;
    usize::try_from(&v).map_err(|_| CryptoError::Internal {
        context: "uniform index",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_square_root_is_exact() {
        for n in 0u64..2000 {
            let r = u64::try_from(&integer_square_root(&BigUint::from(n))).unwrap_or(0);
            assert!(r * r <= n && (r + 1) * (r + 1) > n, "{n}");
        }
        let big = BigUint::from(10u8).pow(40);
        assert_eq!(integer_square_root(&big), BigUint::from(10u8).pow(20));
    }
}

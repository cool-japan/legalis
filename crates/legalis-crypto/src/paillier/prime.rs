//! Probable-prime generation: a trial-division sieve followed by
//! Miller-Rabin with random bases, and secret big-integer handling.

use std::sync::OnceLock;

use num_bigint::BigUint;

use crate::error::{CryptoError, Result};
use crate::rand::SecureRandom;

/// Miller-Rabin rounds applied to a generated prime candidate that survived
/// the sieve. For random candidates of 1024 bits and more, far fewer rounds
/// already give an error probability below 2⁻¹⁰⁰ (FIPS 186-5, table B.1);
/// 40 rounds also bound the error by 2⁻⁸⁰ for adversarial input.
pub(crate) const GENERATION_ROUNDS: usize = 40;

/// Small primes below this bound are used for trial division.
const SIEVE_LIMIT: usize = 1 << 14;

/// Candidates tried after one random starting point before a fresh one is
/// drawn.
const SEARCH_WINDOW: u32 = 1 << 13;

/// Upper bound on random starting points before giving up (never reached
/// with a working generator: the expected number is about two).
const MAX_RESTARTS: usize = 10_000;

/// The odd primes below [`SIEVE_LIMIT`].
fn small_primes() -> &'static [u32] {
    static PRIMES: OnceLock<Vec<u32>> = OnceLock::new();
    PRIMES.get_or_init(|| {
        let mut composite = vec![false; SIEVE_LIMIT];
        let mut out = Vec::new();
        for i in 2..SIEVE_LIMIT {
            if composite[i] {
                continue;
            }
            if i > 2 {
                out.push(i as u32);
            }
            let mut j = i * i;
            while j < SIEVE_LIMIT {
                composite[j] = true;
                j += i;
            }
        }
        out
    })
}

/// A uniformly random integer in `[0, bound)` for `bound > 0`: 64 bits more
/// than needed are drawn and reduced, so the bias is below 2⁻⁶⁴.
pub(crate) fn random_below(rng: &mut dyn SecureRandom, bound: &BigUint) -> Result<BigUint> {
    if bound.bits() == 0 {
        return Err(CryptoError::Internal {
            context: "random_below with a zero bound",
        });
    }
    let len = bound.bits().div_ceil(8) as usize + 8;
    let mut buf = zeroize::Zeroizing::new(vec![0u8; len]);
    rng.fill_bytes(&mut buf)?;
    Ok(BigUint::from_bytes_be(&buf) % bound)
}

/// Miller-Rabin with `rounds` random bases, after trial division by the
/// small primes.
///
/// # Errors
///
/// [`CryptoError::RandomnessUnavailable`].
pub(crate) fn is_probable_prime(
    n: &BigUint,
    rounds: usize,
    rng: &mut dyn SecureRandom,
) -> Result<bool> {
    let two = BigUint::from(2u8);
    if n < &two {
        return Ok(false);
    }
    if n == &two {
        return Ok(true);
    }
    if !n.bit(0) {
        return Ok(false);
    }
    for &p in small_primes() {
        let p_big = BigUint::from(p);
        if n == &p_big {
            return Ok(true);
        }
        if (n % p).bits() == 0 {
            return Ok(false);
        }
    }
    miller_rabin(n, rounds, rng)
}

/// `true` when a small prime divides `n` (and `n` is not that prime).
pub(crate) fn has_small_factor(n: &BigUint) -> bool {
    small_primes()
        .iter()
        .any(|&p| (n % p).bits() == 0 && n != &BigUint::from(p))
}

/// Miller-Rabin for an odd `n` above the sieve limit.
fn miller_rabin(n: &BigUint, rounds: usize, rng: &mut dyn SecureRandom) -> Result<bool> {
    let one = BigUint::from(1u8);
    let n_minus_1 = n - &one;
    let s = n_minus_1.trailing_zeros().unwrap_or(0);
    let d = &n_minus_1 >> s;
    // Bases uniform in [2, n - 2].
    let base_range = n - 3u8;
    'rounds: for _ in 0..rounds {
        let a = random_below(rng, &base_range)? + 2u8;
        let mut x = a.modpow(&d, n);
        if x == one || x == n_minus_1 {
            continue;
        }
        for _ in 1..s {
            x = x.modpow(&BigUint::from(2u8), n);
            if x == n_minus_1 {
                continue 'rounds;
            }
            if x == one {
                return Ok(false);
            }
        }
        return Ok(false);
    }
    Ok(true)
}

/// A random probable prime of exactly `bits` bits whose two top bits are
/// set (so that the product of two such primes has exactly `2·bits` bits).
///
/// Search: draw a random odd starting point with the top two bits set,
/// then scan `x, x + 2, …` inside a window, skipping candidates divisible by
/// a small prime (incremental residues, no big-integer division per step),
/// and test survivors with Miller-Rabin ([`GENERATION_ROUNDS`] rounds after
/// a single-round screen).
///
/// # Errors
///
/// [`CryptoError::Malformed`] for fewer than 16 bits;
/// [`CryptoError::RandomnessUnavailable`]; [`CryptoError::Internal`] if no
/// prime is found (a broken generator).
pub(crate) fn generate_prime(rng: &mut dyn SecureRandom, bits: u64) -> Result<BigUint> {
    if bits < 16 {
        return Err(CryptoError::malformed(
            "prime size",
            "at least 16 bits are required",
        ));
    }
    let primes = small_primes();
    let byte_len = bits.div_ceil(8) as usize;
    for _ in 0..MAX_RESTARTS {
        let mut buf = zeroize::Zeroizing::new(vec![0u8; byte_len]);
        rng.fill_bytes(&mut buf)?;
        let mut x = BigUint::from_bytes_be(&buf);
        // Keep exactly `bits` bits, set the two top bits and the low bit.
        let excess = (byte_len as u64) * 8 - bits;
        x >>= excess;
        x.set_bit(bits - 1, true);
        x.set_bit(bits - 2, true);
        x.set_bit(0, true);
        // A residue below p < 2^14 has at most one digit; no digit means 0.
        let residues: Vec<u32> = primes
            .iter()
            .map(|&p| (&x % p).iter_u32_digits().next().unwrap_or(0))
            .collect();
        let mut delta = 0u32;
        while delta < SEARCH_WINDOW {
            let divisible = primes
                .iter()
                .zip(&residues)
                .any(|(&p, &r)| (u64::from(r) + u64::from(delta)) % u64::from(p) == 0);
            if !divisible {
                let candidate = &x + delta;
                if candidate.bits() != bits {
                    break;
                }
                if miller_rabin(&candidate, 1, rng)?
                    && miller_rabin(&candidate, GENERATION_ROUNDS, rng)?
                {
                    return Ok(candidate);
                }
            }
            delta += 2;
        }
    }
    Err(CryptoError::Internal {
        context: "no prime found: the random generator is not working",
    })
}

/// A secret non-negative integer, overwritten with zeros on drop and never
/// printed.
///
/// `num-bigint` has no zeroisation support: this overwrites the limbs this
/// value owns, but the temporaries created while computing with it are
/// freed without being wiped (see the module's security model).
pub(crate) struct SecretUint(BigUint);

impl SecretUint {
    pub(crate) fn new(value: BigUint) -> Self {
        Self(value)
    }

    pub(crate) fn get(&self) -> &BigUint {
        &self.0
    }
}

impl Clone for SecretUint {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl Drop for SecretUint {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Overwrites the limbs of `x` with zeros in place (the buffer is reused by
/// `assign_from_slice` before it is released).
pub(crate) fn wipe(x: &mut BigUint) {
    let digits = x.iter_u32_digits().len();
    let zeros = vec![0u32; digits];
    x.assign_from_slice(&zeros);
    std::hint::black_box(&x);
}

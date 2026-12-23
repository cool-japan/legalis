//! A seedable random source for simulations.
//!
//! [`SimRng`] drives every randomised algorithm of this crate (simulated
//! annealing, gossip peer selection, replay-buffer sampling,
//! epsilon-greedy exploration, Monte Carlo estimation). A module that
//! randomises takes a `&mut SimRng` (or owns one built from a seed), never
//! an unseeded generator, so that every run can be reproduced from its seed.
//!
//! The generator is xoshiro256** (Blackman and Vigna, 2018), with its state
//! expanded from a 64-bit seed by SplitMix64, as its authors recommend. It
//! is fast and statistically strong, and it is **not cryptographic**: its
//! output is predictable from a few outputs. Never use it for keys, nonces,
//! tokens, salts or anything else an adversary must not guess; those come
//! from `legalis_crypto::rand`. [`SimRng::from_system_entropy`] seeds it
//! from that CSPRNG when a run does not need to be repeatable.
//!
//! # Example
//!
//! ```
//! use legalis_core::sim_rng::SimRng;
//!
//! let mut a = SimRng::seed_from_u64(42);
//! let mut b = SimRng::seed_from_u64(42);
//! assert_eq!(a.next_u64(), b.next_u64());
//!
//! let x = a.gen_f64();
//! assert!((0.0..1.0).contains(&x));
//! let die = a.gen_range_u64(1, 7).unwrap();
//! assert!((1..7).contains(&die));
//! ```

/// A seedable, reproducible, non-cryptographic random generator
/// (xoshiro256**).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimRng {
    state: [u64; 4],
    seed: u64,
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

impl SimRng {
    /// A generator whose whole output is determined by `seed`.
    #[must_use]
    pub fn seed_from_u64(seed: u64) -> Self {
        let mut sm = seed;
        let state = [
            splitmix64(&mut sm),
            splitmix64(&mut sm),
            splitmix64(&mut sm),
            splitmix64(&mut sm),
        ];
        // SplitMix64 is a bijection of its counter, so four consecutive
        // outputs are never all zero (the one state xoshiro must avoid).
        Self { state, seed }
    }

    /// A generator seeded from the operating system through
    /// `legalis_crypto::rand`, for runs that need not be repeatable. The
    /// seed is available from [`SimRng::seed`] so that an interesting run
    /// can still be replayed.
    ///
    /// # Errors
    ///
    /// The error of `legalis_crypto::rand` when the system source of
    /// randomness is unavailable.
    pub fn from_system_entropy() -> Result<Self, legalis_crypto::CryptoError> {
        let seed = legalis_crypto::rand::random_u64()?;
        Ok(Self::seed_from_u64(seed))
    }

    /// The seed this generator was built from.
    #[must_use]
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// An independent generator derived from this one (for a sub-task or a
    /// thread). Deterministic: the same parent state gives the same child.
    #[must_use]
    pub fn fork(&mut self) -> Self {
        Self::seed_from_u64(self.next_u64())
    }

    /// The next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        let s = &mut self.state;
        let result = s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = s[1] << 17;
        s[2] ^= s[0];
        s[3] ^= s[1];
        s[1] ^= s[2];
        s[0] ^= s[3];
        s[2] ^= t;
        s[3] = s[3].rotate_left(45);
        result
    }

    /// The next 32 random bits (the high half of [`SimRng::next_u64`]).
    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// A uniform `f64` in `[0, 1)` with 53 random bits.
    pub fn gen_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }

    /// `true` with probability `p`, or `None` when `p` is not in `[0, 1]`.
    pub fn gen_bool(&mut self, p: f64) -> Option<bool> {
        if !(0.0..=1.0).contains(&p) {
            return None;
        }
        Some(self.gen_f64() < p)
    }

    /// A uniform integer in `[low, high)` without modulo bias (Lemire's
    /// method), or `None` when the range is empty.
    pub fn gen_range_u64(&mut self, low: u64, high: u64) -> Option<u64> {
        if low >= high {
            return None;
        }
        let span = high - low;
        let threshold = span.wrapping_neg() % span;
        loop {
            let m = u128::from(self.next_u64()) * u128::from(span);
            if (m as u64) >= threshold {
                return Some(low + (m >> 64) as u64);
            }
        }
    }

    /// A uniform index in `[0, len)`, or `None` when `len` is zero.
    pub fn gen_index(&mut self, len: usize) -> Option<usize> {
        self.gen_range_u64(0, len as u64).map(|i| i as usize)
    }

    /// A uniform `f64` in `[low, high)`, or `None` when the bounds are not
    /// finite or `low >= high`.
    pub fn gen_range_f64(&mut self, low: f64, high: f64) -> Option<f64> {
        if !low.is_finite() || !high.is_finite() || low >= high {
            return None;
        }
        let x = low + (high - low) * self.gen_f64();
        // Rounding can land exactly on `high`; keep the interval half open.
        Some(if x >= high { low } else { x })
    }

    /// A normally distributed `f64` (Box-Muller), or `None` when `std_dev`
    /// is negative or a parameter is not finite.
    pub fn gen_normal(&mut self, mean: f64, std_dev: f64) -> Option<f64> {
        if !mean.is_finite() || !std_dev.is_finite() || std_dev < 0.0 {
            return None;
        }
        // 1 - u is in (0, 1], so the logarithm is finite.
        let u1 = 1.0 - self.gen_f64();
        let u2 = self.gen_f64();
        let radius = (-2.0 * u1.ln()).sqrt();
        Some(mean + std_dev * radius * (2.0 * std::f64::consts::PI * u2).cos())
    }

    /// A uniformly chosen element, or `None` for an empty slice.
    pub fn choose<'a, T>(&mut self, items: &'a [T]) -> Option<&'a T> {
        self.gen_index(items.len()).and_then(|i| items.get(i))
    }

    /// Shuffles `items` uniformly (Fisher-Yates).
    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            if let Some(j) = self.gen_index(i + 1) {
                items.swap(i, j);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_output_for_seed_zero() {
        // xoshiro256** seeded by SplitMix64(0); SplitMix64(0) begins
        // 0xe220a8397b1dcdaf, 0x6e789e6aa1b965f4, ... (reference values).
        let mut rng = SimRng::seed_from_u64(0);
        assert_eq!(
            rng.state,
            [
                0xe220_a839_7b1d_cdaf,
                0x6e78_9e6a_a1b9_65f4,
                0x06c4_5d18_8009_454f,
                0xf88b_b8a8_724c_81ec
            ]
        );
        let out: Vec<u64> = (0..4).map(|_| rng.next_u64()).collect();
        assert_eq!(
            out,
            vec![
                0x99ec_5f36_cb75_f2b4,
                0xbf6e_1f78_4956_452a,
                0x1a5f_849d_4933_e6e0,
                0x6aa5_94f1_262d_2d2c
            ]
        );
    }

    #[test]
    fn ranges_are_respected_and_unbiased_enough() {
        let mut rng = SimRng::seed_from_u64(7);
        let mut counts = [0u32; 6];
        for _ in 0..60_000 {
            let v = rng.gen_range_u64(0, 6).unwrap_or(99);
            assert!(v < 6);
            counts[v as usize] += 1;
        }
        for c in counts {
            assert!((9_000..11_000).contains(&c), "count {c}");
        }
        assert_eq!(rng.gen_range_u64(5, 5), None);
        assert_eq!(rng.gen_bool(1.5), None);
        assert_eq!(rng.gen_range_f64(1.0, f64::NAN), None);
        assert_eq!(rng.gen_normal(0.0, -1.0), None);
    }

    #[test]
    fn shuffle_is_a_permutation_and_reproducible() {
        let mut a = SimRng::seed_from_u64(99);
        let mut b = SimRng::seed_from_u64(99);
        let mut x: Vec<u32> = (0..50).collect();
        let mut y = x.clone();
        a.shuffle(&mut x);
        b.shuffle(&mut y);
        assert_eq!(x, y);
        let mut sorted = x.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..50).collect::<Vec<_>>());
        assert_ne!(x, sorted);
    }

    #[test]
    fn normal_has_expected_moments() {
        let mut rng = SimRng::seed_from_u64(3);
        let n = 20_000;
        let samples: Vec<f64> = (0..n).filter_map(|_| rng.gen_normal(10.0, 2.0)).collect();
        let mean = samples.iter().sum::<f64>() / n as f64;
        let var = samples.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n as f64;
        assert!((mean - 10.0).abs() < 0.1, "mean {mean}");
        assert!((var - 4.0).abs() < 0.2, "var {var}");
    }

    #[test]
    fn fork_is_deterministic_and_distinct() {
        let mut a = SimRng::seed_from_u64(1);
        let mut b = SimRng::seed_from_u64(1);
        let mut ca = a.fork();
        let mut cb = b.fork();
        assert_eq!(ca.next_u64(), cb.next_u64());
        assert_ne!(a.next_u64(), ca.next_u64());
    }
}

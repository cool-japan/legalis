//! Crate-private bridge from [`crate::rand::SecureRandom`] to the infallible
//! `rand_core` generator that the ML-DSA / ML-KEM / ECDSA backends take.
//!
//! The backends require an infallible `CryptoRng`, while this crate's
//! randomness source is fallible ([`CryptoError::RandomnessUnavailable`]).
//! Instead of an adapter that would have to panic on failure, every
//! operation draws a fresh 32-byte seed from the caller's [`SecureRandom`]
//! (fallibly, up front) and runs a ChaCha20 generator from it. ChaCha20 keyed
//! with 256 fresh bits is a CSPRNG; the generator lives for one operation.
//!
//! [`CryptoError::RandomnessUnavailable`]: crate::CryptoError::RandomnessUnavailable

use rand_chacha::ChaCha20Rng;
use rand_chacha::rand_core::SeedableRng;
use zeroize::Zeroizing;

use crate::error::Result;
use crate::rand::SecureRandom;

/// A ChaCha20 generator seeded with 32 bytes from `rng`.
pub(crate) fn operation_rng(rng: &mut dyn SecureRandom) -> Result<ChaCha20Rng> {
    let mut seed = Zeroizing::new([0u8; 32]);
    rng.fill_bytes(seed.as_mut_slice())?;
    Ok(ChaCha20Rng::from_seed(*seed))
}

#[cfg(test)]
mod tests {
    use rand_chacha::rand_core::Rng;

    use super::*;
    use crate::rand::DeterministicRng;

    #[test]
    fn seeded_from_the_secure_random_source() {
        let mut a = operation_rng(&mut DeterministicRng::from_seed([3; 32])).unwrap();
        let mut b = operation_rng(&mut DeterministicRng::from_seed([3; 32])).unwrap();
        let mut c = operation_rng(&mut DeterministicRng::from_seed([4; 32])).unwrap();
        assert_eq!(a.next_u64(), b.next_u64());
        assert_ne!(a.next_u64(), c.next_u64());
    }
}

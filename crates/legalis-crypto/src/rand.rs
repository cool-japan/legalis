//! The workspace's one entry point for cryptographic randomness.
//!
//! Every key, nonce, salt and token in Legalis comes from here. The source
//! is OxiCrypto's per-thread ChaCha20 generator, seeded from the operating
//! system (`getrandom`) and reseeded automatically after `fork()`.
//!
//! * [`fill_random`], [`random_array`], [`random_bytes`], [`random_u64`]:
//!   raw randomness.
//! * [`random_token`]: an unguessable base64url token (session IDs, API
//!   keys, CSRF tokens), at least [`MIN_TOKEN_BYTES`] bytes of entropy.
//! * [`SecureRandom`]: the trait APIs take when a caller must be able to
//!   substitute a reproducible generator in tests. It is sealed: the only
//!   implementations are [`SystemRandom`] and, for tests only,
//!   `DeterministicRng` (behind the `test-util` feature).
//!
//! Failures of the operating system's source are reported as
//! [`CryptoError::RandomnessUnavailable`]; nothing here falls back to a
//! weaker source.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::rand::{random_array, random_token, SecureRandom, SystemRandom};
//!
//! let key: [u8; 32] = random_array()?;
//! let token = random_token(32)?;
//! assert_eq!(token.len(), 43); // 32 bytes in unpadded base64url
//!
//! let mut rng = SystemRandom;
//! let mut nonce = [0u8; 24];
//! rng.fill_bytes(&mut nonce)?;
//! # let _ = key;
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

use oxicrypto_core::Rng as _;

use crate::encoding::base64url_encode;
use crate::error::{CryptoError, Result};

/// Smallest token accepted by [`random_token`], in bytes (128 bits).
pub const MIN_TOKEN_BYTES: usize = 16;

/// Fills `buf` with cryptographically secure random bytes.
///
/// # Errors
///
/// [`CryptoError::RandomnessUnavailable`] when the operating system's
/// source cannot be read.
pub fn fill_random(buf: &mut [u8]) -> Result<()> {
    oxicrypto_rand::with_thread_rng(|rng| rng.fill(buf))
        .map_err(|_| CryptoError::RandomnessUnavailable)
}

/// A random fixed-size array.
///
/// # Errors
///
/// As for [`fill_random`].
pub fn random_array<const N: usize>() -> Result<[u8; N]> {
    let mut out = [0u8; N];
    fill_random(&mut out)?;
    Ok(out)
}

/// `len` random bytes.
///
/// # Errors
///
/// As for [`fill_random`].
pub fn random_bytes(len: usize) -> Result<Vec<u8>> {
    let mut out = vec![0u8; len];
    fill_random(&mut out)?;
    Ok(out)
}

/// A uniformly random `u64`.
///
/// # Errors
///
/// As for [`fill_random`].
pub fn random_u64() -> Result<u64> {
    Ok(u64::from_le_bytes(random_array()?))
}

/// A random token of `entropy_bytes` bytes, encoded as unpadded base64url.
///
/// # Errors
///
/// [`CryptoError::Malformed`] when `entropy_bytes` is below
/// [`MIN_TOKEN_BYTES`]; otherwise as for [`fill_random`].
pub fn random_token(entropy_bytes: usize) -> Result<String> {
    if entropy_bytes < MIN_TOKEN_BYTES {
        return Err(CryptoError::malformed(
            "random token length",
            format!("at least {MIN_TOKEN_BYTES} bytes are required, requested {entropy_bytes}"),
        ));
    }
    Ok(base64url_encode(&random_bytes(entropy_bytes)?))
}

mod sealed {
    pub trait Sealed {}
}

/// A source of cryptographically secure random bytes.
///
/// Sealed: implemented only by [`SystemRandom`] and, with the `test-util`
/// feature, by `DeterministicRng` (plus a crate-private generator keyed by
/// a secret seed, used where an operation must be recomputable from that
/// seed, such as the pairwise encapsulations of [`crate::secagg`]).
pub trait SecureRandom: sealed::Sealed + Send {
    /// Fills `dest` with random bytes.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`] when the source fails.
    fn fill_bytes(&mut self, dest: &mut [u8]) -> Result<()>;
}

/// The operating-system-seeded CSPRNG behind [`fill_random`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SystemRandom;

impl sealed::Sealed for SystemRandom {}

impl SecureRandom for SystemRandom {
    fn fill_bytes(&mut self, dest: &mut [u8]) -> Result<()> {
        fill_random(dest)
    }
}

/// Crate-private ChaCha20 stream keyed by a secret, uniformly random
/// 32-byte seed. It makes an operation reproducible by whoever knows the
/// seed (for [`crate::secagg`]: the holder of the seed, or the server after
/// it reconstructed the seed of a client that dropped out). Never key it
/// with anything but a fresh secret seed or a KDF output of one.
pub(crate) struct SeededRandom {
    inner: rand_chacha::ChaCha20Rng,
}

impl SeededRandom {
    /// The stream of `seed`.
    pub(crate) fn new(seed: &[u8; 32]) -> Self {
        use rand_chacha::rand_core::SeedableRng as _;
        Self {
            inner: rand_chacha::ChaCha20Rng::from_seed(*seed),
        }
    }
}

impl sealed::Sealed for SeededRandom {}

impl SecureRandom for SeededRandom {
    fn fill_bytes(&mut self, dest: &mut [u8]) -> Result<()> {
        rand_chacha::rand_core::Rng::fill_bytes(&mut self.inner, dest);
        Ok(())
    }
}

/// A seeded, reproducible generator for tests. **Not a source of secrets.**
///
/// Only compiled for this crate's tests and when the `test-util` feature
/// is enabled (enable it in `[dev-dependencies]` only). The stream is the
/// BLAKE3 extendable output of the seed in key-derivation mode with the
/// context `legalis-crypto/rand/deterministic/v1`, so equal seeds always
/// give equal streams.
///
/// # Example
///
/// ```
/// # #[cfg(feature = "test-util")] {
/// use legalis_crypto::rand::{DeterministicRng, SecureRandom};
///
/// let mut a = DeterministicRng::from_seed([7; 32]);
/// let mut b = DeterministicRng::from_seed([7; 32]);
/// let (mut x, mut y) = ([0u8; 16], [0u8; 16]);
/// a.fill_bytes(&mut x).unwrap();
/// b.fill_bytes(&mut y).unwrap();
/// assert_eq!(x, y);
/// # }
/// ```
#[cfg(any(test, feature = "test-util"))]
pub struct DeterministicRng {
    reader: blake3::OutputReader,
}

#[cfg(any(test, feature = "test-util"))]
impl DeterministicRng {
    /// A generator determined entirely by `seed`.
    #[must_use]
    pub fn from_seed(seed: [u8; 32]) -> Self {
        let mut h = blake3::Hasher::new_derive_key("legalis-crypto/rand/deterministic/v1");
        h.update(&seed);
        Self {
            reader: h.finalize_xof(),
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
impl std::fmt::Debug for DeterministicRng {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeterministicRng(..)")
    }
}

#[cfg(any(test, feature = "test-util"))]
impl sealed::Sealed for DeterministicRng {}

#[cfg(any(test, feature = "test-util"))]
impl SecureRandom for DeterministicRng {
    fn fill_bytes(&mut self, dest: &mut [u8]) -> Result<()> {
        self.reader.fill(dest);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outputs_differ_and_have_requested_sizes() {
        let a: [u8; 32] = random_array().unwrap();
        let b: [u8; 32] = random_array().unwrap();
        assert_ne!(a, b);
        assert_eq!(random_bytes(100).unwrap().len(), 100);
        assert!(random_bytes(0).unwrap().is_empty());
        assert_ne!(random_u64().unwrap(), random_u64().unwrap());
    }

    #[test]
    fn tokens() {
        let t = random_token(16).unwrap();
        assert_eq!(t.len(), 22);
        assert!(
            t.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        );
        assert!(random_token(15).unwrap_err().is_malformed());
        assert_ne!(random_token(32).unwrap(), random_token(32).unwrap());
    }

    #[test]
    fn crude_bit_balance() {
        // 64 KiB of output: the share of set bits must be close to 1/2
        // (expected 262144 ones, standard deviation 362).
        let bytes = random_bytes(65_536).unwrap();
        let ones: u32 = bytes.iter().map(|b| b.count_ones()).sum();
        assert!((258_000..266_300).contains(&ones), "{ones}");
    }

    #[test]
    fn deterministic_rng_is_reproducible_and_seed_sensitive() {
        let mut a = DeterministicRng::from_seed([1; 32]);
        let mut b = DeterministicRng::from_seed([1; 32]);
        let mut c = DeterministicRng::from_seed([2; 32]);
        let (mut x, mut y, mut z) = ([0u8; 64], [0u8; 64], [0u8; 64]);
        a.fill_bytes(&mut x).unwrap();
        b.fill_bytes(&mut y).unwrap();
        c.fill_bytes(&mut z).unwrap();
        assert_eq!(x, y);
        assert_ne!(x, z);
        // Successive calls continue the stream.
        let mut x2 = [0u8; 64];
        a.fill_bytes(&mut x2).unwrap();
        assert_ne!(x, x2);
    }

    #[test]
    fn system_random_through_trait() {
        let mut r: Box<dyn SecureRandom> = Box::new(SystemRandom);
        let mut buf = [0u8; 32];
        r.fill_bytes(&mut buf).unwrap();
        assert_ne!(buf, [0u8; 32]);
    }
}

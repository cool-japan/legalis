//! **Raw** X25519 (RFC 7748) and ML-KEM-768 (FIPS 203) for protocols that
//! define their own combination, such as the TLS 1.3 hybrid group
//! `X25519MLKEM768` (draft-ietf-tls-ecdhe-mlkem: secret `ML-KEM ‖ X25519`,
//! client share `ek ‖ X25519`, server share `ct ‖ X25519`).
//!
//! Nothing here is a default: [`super::seal`] / [`super::open`] (hybrid
//! X25519 + ML-KEM with this crate's combiner) are for the workspace's own
//! encryption. Neither half here is post-quantum secure alone against
//! both threats; use them together, as the protocol defines.
//!
//! Secrets (scalars, seeds, shared secrets) are zeroised on drop and never
//! printed. X25519 refuses an all-zero result (a low-order peer point,
//! RFC 7748 §6.1, RFC 8446 §7.4.2). ML-KEM decapsulation uses implicit
//! rejection (a tampered ciphertext of the right length yields an unrelated
//! secret, never an error) and encapsulation applies the FIPS 203 §7.2
//! input checks to the encapsulation key.

use std::fmt;

use zeroize::Zeroizing;

use super::algorithm::MlKemLevel;
use super::primitives::{
    mlkem_check_public, mlkem_decapsulate, mlkem_encapsulate, mlkem_public_from_seed, x25519_dh,
    x25519_public,
};
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::secret::SecretBytes;

/// X25519 public key and shared secret length.
pub const X25519_KEY_LEN: usize = 32;
/// ML-KEM-768 encapsulation key length.
pub const ML_KEM_768_ENCAPSULATION_KEY_LEN: usize = 1184;
/// ML-KEM-768 ciphertext length.
pub const ML_KEM_768_CIPHERTEXT_LEN: usize = 1088;
/// ML-KEM shared secret length.
pub const ML_KEM_SHARED_SECRET_LEN: usize = 32;
/// ML-KEM decapsulation key seed length (`d ‖ z`, FIPS 203 §6.1).
pub const ML_KEM_SEED_LEN: usize = 64;

/// An X25519 secret scalar (classical; one half of a hybrid exchange).
pub struct X25519Secret {
    scalar: Zeroizing<[u8; X25519_KEY_LEN]>,
    public: [u8; X25519_KEY_LEN],
}

impl X25519Secret {
    /// A fresh scalar from the crate's CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn generate() -> Result<Self> {
        Self::generate_with(&mut SystemRandom)
    }

    /// A fresh scalar from `rng`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn generate_with(rng: &mut dyn SecureRandom) -> Result<Self> {
        let mut scalar = Zeroizing::new([0u8; X25519_KEY_LEN]);
        rng.fill_bytes(scalar.as_mut_slice())?;
        Ok(Self::from_bytes(&scalar))
    }

    /// The scalar of 32 bytes (clamped when used, RFC 7748 §5), for
    /// known-answer tests and stored keys. The caller's copy is not wiped.
    #[must_use]
    pub fn from_bytes(scalar: &[u8; X25519_KEY_LEN]) -> Self {
        let scalar = Zeroizing::new(*scalar);
        let public = x25519_public(&scalar);
        Self { scalar, public }
    }

    /// The public key `X25519(scalar, 9)`.
    #[must_use]
    pub fn public_key(&self) -> [u8; X25519_KEY_LEN] {
        self.public
    }

    /// `X25519(scalar, peer)`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a peer key that is not 32 bytes or
    /// that gives the all-zero secret (a low-order point).
    pub fn diffie_hellman(&self, peer: &[u8]) -> Result<SecretBytes> {
        let peer: [u8; X25519_KEY_LEN] = peer
            .try_into()
            .map_err(|_| CryptoError::malformed("X25519 public key", "must be 32 bytes"))?;
        let shared = x25519_dh(&self.scalar, &peer)?;
        Ok(SecretBytes::from_slice(shared.as_slice()))
    }
}

impl fmt::Debug for X25519Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "X25519Secret({}, redacted)",
            crate::encoding::hex_encode(&self.public)
        )
    }
}

/// An ML-KEM-768 decapsulation key, held as its 64-byte seed `d ‖ z`.
pub struct MlKem768DecapsulationKey {
    seed: Zeroizing<[u8; ML_KEM_SEED_LEN]>,
    encapsulation_key: Vec<u8>,
}

impl MlKem768DecapsulationKey {
    /// A fresh key from the crate's CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn generate() -> Result<Self> {
        Self::generate_with(&mut SystemRandom)
    }

    /// A fresh key from `rng`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn generate_with(rng: &mut dyn SecureRandom) -> Result<Self> {
        let mut seed = Zeroizing::new([0u8; ML_KEM_SEED_LEN]);
        rng.fill_bytes(seed.as_mut_slice())?;
        Ok(Self::from_seed(&seed))
    }

    /// The key of a 64-byte seed `d ‖ z` (`ML-KEM.KeyGen_internal`, FIPS
    /// 203 §6.1), for known-answer tests and stored keys.
    #[must_use]
    pub fn from_seed(seed: &[u8; ML_KEM_SEED_LEN]) -> Self {
        let seed = Zeroizing::new(*seed);
        let encapsulation_key = mlkem_public_from_seed(MlKemLevel::L768, &seed);
        Self {
            seed,
            encapsulation_key,
        }
    }

    /// The encapsulation key (1184 bytes).
    #[must_use]
    pub fn encapsulation_key(&self) -> &[u8] {
        &self.encapsulation_key
    }

    /// `ML-KEM.Decaps(dk, ciphertext)`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a ciphertext that is not 1088 bytes.
    /// A wrong ciphertext of the right length is not an error (implicit
    /// rejection).
    pub fn decapsulate(&self, ciphertext: &[u8]) -> Result<SecretBytes> {
        if ciphertext.len() != ML_KEM_768_CIPHERTEXT_LEN {
            return Err(CryptoError::malformed(
                "ML-KEM-768 ciphertext",
                "must be 1088 bytes",
            ));
        }
        let shared = mlkem_decapsulate(MlKemLevel::L768, &self.seed, ciphertext)?;
        Ok(SecretBytes::from_slice(shared.as_slice()))
    }
}

impl fmt::Debug for MlKem768DecapsulationKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MlKem768DecapsulationKey(redacted)")
    }
}

/// `ML-KEM.Encaps(ek)` with randomness from the crate's CSPRNG:
/// `(ciphertext, shared secret)`.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for an encapsulation key that is not 1184
/// bytes or fails the FIPS 203 §7.2 modulus check;
/// [`CryptoError::RandomnessUnavailable`].
pub fn ml_kem_768_encapsulate(encapsulation_key: &[u8]) -> Result<(Vec<u8>, SecretBytes)> {
    ml_kem_768_encapsulate_with(&mut SystemRandom, encapsulation_key)
}

/// As [`ml_kem_768_encapsulate`] with randomness from `rng`.
///
/// # Errors
///
/// As for [`ml_kem_768_encapsulate`].
pub fn ml_kem_768_encapsulate_with(
    rng: &mut dyn SecureRandom,
    encapsulation_key: &[u8],
) -> Result<(Vec<u8>, SecretBytes)> {
    mlkem_check_public(MlKemLevel::L768, encapsulation_key)?;
    let mut op_rng = crate::rng_bridge::operation_rng(rng)?;
    let (ct, shared) = mlkem_encapsulate(MlKemLevel::L768, encapsulation_key, &mut op_rng)?;
    Ok((ct, SecretBytes::from_slice(shared.as_slice())))
}

/// **Known-answer tests only** (`test-util`): `ML-KEM.Encaps_internal(ek,
/// m)` (FIPS 203 §6.2) with the caller's 32-byte message `m`. Reusing `m`
/// reveals the shared secret; never compiled into a production build.
///
/// # Errors
///
/// As for [`ml_kem_768_encapsulate`].
#[cfg(any(test, feature = "test-util"))]
pub fn ml_kem_768_encapsulate_deterministic(
    encapsulation_key: &[u8],
    m: &[u8; 32],
) -> Result<(Vec<u8>, SecretBytes)> {
    mlkem_check_public(MlKemLevel::L768, encapsulation_key)?;
    let encoded =
        ml_kem::kem::Key::<ml_kem::EncapsulationKey<ml_kem::MlKem768>>::try_from(encapsulation_key)
            .map_err(|_| CryptoError::malformed("ML-KEM-768 public key", "wrong length"))?;
    let ek = ml_kem::EncapsulationKey::<ml_kem::MlKem768>::new(&encoded)
        .map_err(|_| CryptoError::malformed("ML-KEM-768 public key", "fails the modulus check"))?;
    let message = Zeroizing::new(ml_kem::B32::from(*m));
    let (ct, shared) = ek.encapsulate_deterministic(&message);
    let shared = Zeroizing::new(shared);
    Ok((
        ct.as_slice().to_vec(),
        SecretBytes::from_slice(shared.as_slice()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::{hex_decode, hex_encode};
    use crate::rand::DeterministicRng;

    /// RFC 7748 §6.1 (Alice and Bob).
    #[test]
    fn x25519_rfc7748_known_answer() {
        let alice: [u8; 32] =
            hex_decode("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a")
                .unwrap()
                .try_into()
                .unwrap();
        let bob: [u8; 32] =
            hex_decode("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb")
                .unwrap()
                .try_into()
                .unwrap();
        let a = X25519Secret::from_bytes(&alice);
        let b = X25519Secret::from_bytes(&bob);
        assert_eq!(
            hex_encode(&a.public_key()),
            "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"
        );
        let shared = a.diffie_hellman(&b.public_key()).unwrap();
        assert_eq!(
            hex_encode(shared.expose()),
            "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"
        );
        assert_eq!(b.diffie_hellman(&a.public_key()).unwrap(), shared);
        // Low-order point and wrong length.
        assert!(a.diffie_hellman(&[0; 32]).unwrap_err().is_malformed());
        assert!(a.diffie_hellman(&[9; 31]).unwrap_err().is_malformed());
        assert!(format!("{a:?}").contains("redacted"));
    }

    #[test]
    fn ml_kem_768_round_trip_and_implicit_rejection() {
        let mut rng = DeterministicRng::from_seed([2; 32]);
        let dk = MlKem768DecapsulationKey::generate_with(&mut rng).unwrap();
        assert_eq!(
            dk.encapsulation_key().len(),
            ML_KEM_768_ENCAPSULATION_KEY_LEN
        );
        let (ct, ss) = ml_kem_768_encapsulate_with(&mut rng, dk.encapsulation_key()).unwrap();
        assert_eq!(ct.len(), ML_KEM_768_CIPHERTEXT_LEN);
        assert_eq!(dk.decapsulate(&ct).unwrap(), ss);
        let mut tampered = ct.clone();
        tampered[0] ^= 1;
        let other = dk.decapsulate(&tampered).unwrap();
        assert_ne!(other, ss);
        assert!(dk.decapsulate(&ct[1..]).unwrap_err().is_malformed());
        // The FIPS 203 modulus check: a coefficient of 0xfff is >= q.
        let mut bad = dk.encapsulation_key().to_vec();
        bad[0] = 0xff;
        bad[1] |= 0x0f;
        assert!(ml_kem_768_encapsulate(&bad).unwrap_err().is_malformed());
        assert!(
            ml_kem_768_encapsulate(&bad[1..])
                .unwrap_err()
                .is_malformed()
        );
        // Deterministic encapsulation agrees with decapsulation.
        let (ct2, ss2) =
            ml_kem_768_encapsulate_deterministic(dk.encapsulation_key(), &[4; 32]).unwrap();
        assert_eq!(dk.decapsulate(&ct2).unwrap(), ss2);
        let (ct3, _) =
            ml_kem_768_encapsulate_deterministic(dk.encapsulation_key(), &[4; 32]).unwrap();
        assert_eq!(ct2, ct3);
        // A seed gives the same key as before.
        assert_eq!(
            MlKem768DecapsulationKey::from_seed(&[1; 64]).encapsulation_key(),
            MlKem768DecapsulationKey::from_seed(&[1; 64]).encapsulation_key()
        );
    }
}

//! Symmetric AEAD keys.

use std::fmt;

use zeroize::Zeroizing;

use super::algorithm::{AeadAlgorithm, KEY_LEN};
use crate::error::{CryptoError, Result};
use crate::hash::{frame, validate_domain};
use crate::kdf::{PasswordKeySpec, hkdf_sha256};

/// HKDF `info` prefix for [`SymmetricKey::derive`].
const DERIVE_TAG: &[u8] = b"legalis-crypto/aead/key/v1";

/// A 256-bit AEAD key bound to one [`AeadAlgorithm`].
///
/// The key bytes are zeroised when the value is dropped and never appear in
/// `Debug` output. Binding the algorithm to the key means a key is never
/// used with two different ciphers.
///
/// # Example
///
/// ```
/// use legalis_crypto::aead::{AeadAlgorithm, SymmetricKey};
///
/// let k = SymmetricKey::generate(AeadAlgorithm::XChaCha20Poly1305)?;
/// assert_eq!(format!("{k:?}"), "SymmetricKey(xchacha20-poly1305, redacted)");
///
/// // Derived keys are reproducible from the same input key and context.
/// let master = [9u8; 32];
/// let a = SymmetricKey::derive(AeadAlgorithm::default(), &master, b"", "legalis/audit/export/v1")?;
/// let b = SymmetricKey::derive(AeadAlgorithm::default(), &master, b"", "legalis/audit/export/v1")?;
/// assert_eq!(a, b);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone)]
pub struct SymmetricKey {
    algorithm: AeadAlgorithm,
    bytes: Zeroizing<[u8; KEY_LEN]>,
}

impl SymmetricKey {
    /// A fresh random key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`] if randomness cannot be drawn.
    pub fn generate(algorithm: AeadAlgorithm) -> Result<Self> {
        let mut bytes = Zeroizing::new([0u8; KEY_LEN]);
        crate::rand::fill_random(bytes.as_mut_slice())?;
        Ok(Self { algorithm, bytes })
    }

    /// Wraps existing key bytes.
    #[must_use]
    pub fn from_bytes(algorithm: AeadAlgorithm, bytes: [u8; KEY_LEN]) -> Self {
        Self {
            algorithm,
            bytes: Zeroizing::new(bytes),
        }
    }

    /// Copies key bytes from a slice.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] unless the slice is exactly 32 bytes.
    pub fn from_slice(algorithm: AeadAlgorithm, bytes: &[u8]) -> Result<Self> {
        if bytes.len() != KEY_LEN {
            return Err(CryptoError::malformed(
                "AEAD key",
                format!("must be {KEY_LEN} bytes, found {}", bytes.len()),
            ));
        }
        let mut k = Zeroizing::new([0u8; KEY_LEN]);
        k.copy_from_slice(bytes);
        Ok(Self {
            algorithm,
            bytes: k,
        })
    }

    /// Derives a key with HKDF-SHA256 from input key material.
    ///
    /// `context` is a domain tag (`legalis/<area>/<purpose>/v<N>`); different
    /// contexts or algorithms give independent keys. The HKDF `info` is
    /// `F("legalis-crypto/aead/key/v1") || F(algorithm name) || F(context)`
    /// with `F(x) = u64be(len(x)) || x`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an empty `ikm` or a bad `context`.
    pub fn derive(
        algorithm: AeadAlgorithm,
        ikm: &[u8],
        salt: &[u8],
        context: &str,
    ) -> Result<Self> {
        if ikm.is_empty() {
            return Err(CryptoError::malformed(
                "AEAD key derivation",
                "input key material must not be empty",
            ));
        }
        validate_domain(context)?;
        let mut info = Vec::new();
        frame(&mut info, DERIVE_TAG);
        frame(&mut info, algorithm.name().as_bytes());
        frame(&mut info, context.as_bytes());
        let okm = hkdf_sha256(salt, ikm, &info, KEY_LEN)?;
        Self::from_slice(algorithm, okm.expose())
    }

    /// Derives a key-wrapping key from a password with Argon2id.
    ///
    /// # Errors
    ///
    /// As for [`PasswordKeySpec::derive_key`].
    pub fn from_password(
        algorithm: AeadAlgorithm,
        spec: &PasswordKeySpec,
        password: &[u8],
    ) -> Result<Self> {
        let okm = spec.derive_key(password)?;
        Self::from_slice(algorithm, okm.expose())
    }

    /// The algorithm this key is bound to.
    #[must_use]
    pub fn algorithm(&self) -> AeadAlgorithm {
        self.algorithm
    }

    /// Borrows the raw key bytes, for wrapping or export by a key store.
    /// Do not log or persist the result in clear.
    #[must_use]
    pub fn expose_secret(&self) -> &[u8; KEY_LEN] {
        &self.bytes
    }
}

impl PartialEq for SymmetricKey {
    /// Constant-time in the key bytes.
    fn eq(&self, other: &Self) -> bool {
        use subtle::ConstantTimeEq;
        self.algorithm == other.algorithm && bool::from(self.bytes.ct_eq(&*other.bytes))
    }
}

impl Eq for SymmetricKey {}

impl fmt::Debug for SymmetricKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SymmetricKey({}, redacted)", self.algorithm)
    }
}

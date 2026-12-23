//! Raw Ed25519 for a seed the caller holds (NATS NKeys, X.509 / CMS
//! software keys): pure RFC 8032 over the caller's bytes, behind the same
//! guard as every other raw Ed25519 path of this crate.

use std::fmt;

use zeroize::Zeroizing;

use crate::encoding::hex_encode;
use crate::error::{CryptoError, Result};
use crate::secret::SecretBytes;
use crate::sign::primitives::{ed25519_public_from_seed, ed25519_sign};
use crate::sign::tbs::starts_like_transcript;

/// An Ed25519 key for **raw** signatures (pure RFC 8032 over exactly the
/// caller's bytes, no transcript framing). Classical only; for
/// interoperability with protocols that dictate Ed25519 (NATS NKey nonce
/// signatures, X.509 / CMS, JWS `EdDSA`). Use [`crate::sign`] for this
/// crate's own signatures.
///
/// The seed is zeroised on drop and never printed.
///
/// **Guard.** A message that begins with `F("legalis-crypto/sign/v1")`
/// (the first 30 bytes of every framed transcript of [`crate::sign`]) is
/// refused with [`CryptoError::KeyUnusable`], so a raw signature can never
/// verify as one of the crate's framed signatures even when the same seed
/// is also used there. Every raw Ed25519 path of this crate
/// ([`crate::keystore::KeyBackend::sign_raw`], [`super::ExternalPrivateKey`])
/// applies the same rule.
///
/// # Example
///
/// ```
/// use legalis_crypto::external::{ExternalPublicKey, ExternalKeyPolicy, ExternalScheme, RawEd25519Signer};
///
/// let signer = RawEd25519Signer::from_seed(&[7; 32]);
/// let signature = signer.sign(b"nonce from the server")?;
/// let public = ExternalPublicKey::ed25519(&signer.public_key())?;
/// public.verify(&ExternalKeyPolicy::default(), &ExternalScheme::ed25519(), b"nonce from the server", &signature)?;
/// assert!(format!("{signer:?}").contains("redacted"));
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub struct RawEd25519Signer {
    seed: Zeroizing<[u8; 32]>,
    public: [u8; 32],
}

impl RawEd25519Signer {
    /// The signer of a 32-byte RFC 8032 seed (private key). The caller's
    /// copy is not wiped; the signer's own copy is.
    #[must_use]
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        let seed = Zeroizing::new(*seed);
        let public = ed25519_public_from_seed(&seed);
        Self { seed, public }
    }

    /// The signer of a seed given as a slice.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] unless `seed` is 32 bytes.
    pub fn from_seed_slice(seed: &[u8]) -> Result<Self> {
        let array: Zeroizing<[u8; 32]> = Zeroizing::new(
            seed.try_into()
                .map_err(|_| CryptoError::malformed("Ed25519 seed", "must be 32 bytes"))?,
        );
        Ok(Self::from_seed(&array))
    }

    /// A fresh key from the crate's CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn generate() -> Result<Self> {
        let mut seed = Zeroizing::new([0u8; 32]);
        crate::rand::fill_random(seed.as_mut_slice())?;
        Ok(Self::from_seed(&seed))
    }

    /// The 32-byte public key (RFC 8032 encoding).
    #[must_use]
    pub fn public_key(&self) -> [u8; 32] {
        self.public
    }

    /// The seed, for writing a key file the caller protects (PKCS #8, a
    /// NATS seed). Zeroised on drop.
    #[must_use]
    pub fn expose_seed(&self) -> SecretBytes {
        SecretBytes::from_slice(self.seed.as_slice())
    }

    /// Signs exactly `message` (RFC 8032 §5.1.6).
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyUnusable`] for a message that begins with the
    /// framed-transcript prefix (see the type documentation).
    pub fn sign(&self, message: &[u8]) -> Result<[u8; 64]> {
        if starts_like_transcript(message) {
            return Err(CryptoError::KeyUnusable {
                key_id: format!("ed25519:{}", hex_encode(&self.public)),
                reason: "a raw Ed25519 message may not begin with this crate's signing \
                         transcript prefix"
                    .into(),
            });
        }
        ed25519_sign(&self.seed, message)
    }
}

impl fmt::Debug for RawEd25519Signer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "RawEd25519Signer({}, redacted)",
            hex_encode(&self.public)
        )
    }
}

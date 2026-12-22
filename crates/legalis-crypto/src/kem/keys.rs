//! Recipient keys, KEM ciphertexts and shared secrets.

use std::fmt;

use zeroize::Zeroizing;

use super::algorithm::{KemAlgorithm, MLKEM_SEED_LEN, X25519_LEN};
use super::primitives::{
    CombinerInput, combine, mlkem_check_public, mlkem_decapsulate, mlkem_encapsulate,
    mlkem_public_from_seed, x25519_check_public, x25519_dh, x25519_public,
};
use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::secret::SecretBytes;
use crate::sign::PublicKeyId;

/// Magic bytes of an encoded recipient (encapsulation) public key: `"LGEK"`.
pub const RECIPIENT_PUBLIC_KEY_MAGIC: [u8; 4] = *b"LGEK";
/// Magic bytes of an encoded recipient (decapsulation) secret key: `"LGDK"`.
pub const RECIPIENT_SECRET_KEY_MAGIC: [u8; 4] = *b"LGDK";
/// Format version of encoded KEM keys and sealed boxes.
pub const KEM_FORMAT_VERSION: u8 = 1;

/// A recipient's public encryption key, tagged with its algorithm.
///
/// # Byte layout (version 1)
///
/// | Offset | Length | Field |
/// |---|---|---|
/// | 0 | 4 | magic `"LGEK"` |
/// | 4 | 1 | format version `0x01` |
/// | 5 | 1 | algorithm id ([`KemAlgorithm::id`]) |
/// | 6 | n | X25519 public key (32) and/or ML-KEM encapsulation key (768: 1184, 1024: 1568), X25519 first |
///
/// Text form: unpadded base64url. Parsing rejects a low-order X25519
/// component (RFC 7748 §6.1: a DH with it would give the all-zero secret)
/// and runs the FIPS 203 §7.2 encapsulation-key check on the ML-KEM
/// component.
///
/// # Example
///
/// ```
/// use legalis_crypto::kem::{KemAlgorithm, RecipientPublicKey, RecipientSecretKey};
///
/// let sk = RecipientSecretKey::generate(KemAlgorithm::default())?;
/// let text = sk.public_key().to_string();
/// let pk: RecipientPublicKey = text.parse()?;
/// assert_eq!(pk.key_id(), sk.key_id());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct RecipientPublicKey {
    algorithm: KemAlgorithm,
    material: Vec<u8>,
    id: PublicKeyId,
}

impl RecipientPublicKey {
    fn from_material(algorithm: KemAlgorithm, material: Vec<u8>) -> Result<Self> {
        if material.len() != algorithm.public_key_len() {
            return Err(CryptoError::malformed(
                "recipient public key",
                format!(
                    "{algorithm} key material must be {} bytes, found {}",
                    algorithm.public_key_len(),
                    material.len()
                ),
            ));
        }
        if algorithm.has_x25519() {
            x25519_check_public(&material[..X25519_LEN])?;
        }
        if let Some(level) = algorithm.mlkem_level() {
            let offset = if algorithm.has_x25519() {
                X25519_LEN
            } else {
                0
            };
            mlkem_check_public(level, &material[offset..])?;
        }
        let mut encoded = Vec::with_capacity(6 + material.len());
        encoded.extend_from_slice(&RECIPIENT_PUBLIC_KEY_MAGIC);
        encoded.push(KEM_FORMAT_VERSION);
        encoded.push(algorithm.id());
        encoded.extend_from_slice(&material);
        let id = PublicKeyId::of_encoding(&encoded)?;
        Ok(Self {
            algorithm,
            material,
            id,
        })
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad encoding or invalid key
    /// material; [`CryptoError::UnsupportedVersion`] /
    /// [`CryptoError::UnsupportedAlgorithm`] for unknown header bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("recipient public key", bytes);
        r.header(&RECIPIENT_PUBLIC_KEY_MAGIC, KEM_FORMAT_VERSION)?;
        let algorithm = KemAlgorithm::from_id(r.u8()?)?;
        let material = r.take(algorithm.public_key_len())?.to_vec();
        r.finish()?;
        Self::from_material(algorithm, material)
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(6 + self.material.len());
        out.extend_from_slice(&RECIPIENT_PUBLIC_KEY_MAGIC);
        out.push(KEM_FORMAT_VERSION);
        out.push(self.algorithm.id());
        out.extend_from_slice(&self.material);
        out
    }

    /// The algorithm.
    #[must_use]
    pub fn algorithm(&self) -> KemAlgorithm {
        self.algorithm
    }

    /// The key id (digest of [`RecipientPublicKey::to_bytes`]).
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        self.id
    }

    /// The (X25519, ML-KEM-768) components; absent ones are empty.
    pub(crate) fn components(&self) -> (&[u8], &[u8]) {
        if self.algorithm.has_x25519() {
            self.material.split_at(X25519_LEN)
        } else {
            (&[], &self.material)
        }
    }
}

impl fmt::Debug for RecipientPublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RecipientPublicKey({}, {})", self.algorithm, self.id)
    }
}

base64url_text_impls!(
    RecipientPublicKey,
    "a base64url-encoded recipient public key"
);

/// A KEM ciphertext: the ephemeral X25519 public key and/or the ML-KEM-768
/// ciphertext (X25519 first), for one [`KemAlgorithm`].
#[derive(Clone, PartialEq, Eq)]
pub struct KemCiphertext {
    algorithm: KemAlgorithm,
    bytes: Vec<u8>,
}

impl KemCiphertext {
    /// Wraps ciphertext bytes, checking their length.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the length is not
    /// [`KemAlgorithm::ciphertext_len`].
    pub fn from_bytes(algorithm: KemAlgorithm, bytes: &[u8]) -> Result<Self> {
        if bytes.len() != algorithm.ciphertext_len() {
            return Err(CryptoError::malformed(
                "KEM ciphertext",
                format!(
                    "{algorithm} ciphertext must be {} bytes, found {}",
                    algorithm.ciphertext_len(),
                    bytes.len()
                ),
            ));
        }
        Ok(Self {
            algorithm,
            bytes: bytes.to_vec(),
        })
    }

    /// The algorithm.
    #[must_use]
    pub fn algorithm(&self) -> KemAlgorithm {
        self.algorithm
    }

    /// The ciphertext bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    fn components(&self) -> (&[u8], &[u8]) {
        if self.algorithm.has_x25519() {
            self.bytes.split_at(X25519_LEN)
        } else {
            (&[], &self.bytes)
        }
    }
}

impl fmt::Debug for KemCiphertext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "KemCiphertext({}, {} bytes)",
            self.algorithm,
            self.bytes.len()
        )
    }
}

/// The 32-byte combined shared secret of an encapsulation. Zeroised on
/// drop, redacted in `Debug`.
#[derive(Clone)]
pub struct KemSharedSecret(Zeroizing<[u8; 32]>);

impl KemSharedSecret {
    /// Borrows the secret. Do not log or persist it.
    #[must_use]
    pub fn expose(&self) -> &[u8; 32] {
        &self.0
    }
}

impl PartialEq for KemSharedSecret {
    /// Constant-time.
    fn eq(&self, other: &Self) -> bool {
        use subtle::ConstantTimeEq;
        bool::from(self.0.ct_eq(&*other.0))
    }
}

impl Eq for KemSharedSecret {}

impl fmt::Debug for KemSharedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KemSharedSecret(redacted)")
    }
}

/// Encapsulates a fresh shared secret to `recipient` with the system CSPRNG.
///
/// # Errors
///
/// [`CryptoError::RandomnessUnavailable`]; [`CryptoError::Malformed`] for a
/// low-order X25519 recipient key.
///
/// # Example
///
/// ```
/// use legalis_crypto::kem::{encapsulate, Decapsulator, KemAlgorithm, RecipientSecretKey};
///
/// let sk = RecipientSecretKey::generate(KemAlgorithm::default())?;
/// let (ct, ss) = encapsulate(sk.public_key())?;
/// assert_eq!(sk.decapsulate(&ct)?, ss);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub fn encapsulate(recipient: &RecipientPublicKey) -> Result<(KemCiphertext, KemSharedSecret)> {
    encapsulate_with(&mut SystemRandom, recipient)
}

/// As [`encapsulate`], drawing randomness from `rng`.
///
/// # Errors
///
/// As for [`encapsulate`].
pub fn encapsulate_with(
    rng: &mut dyn SecureRandom,
    recipient: &RecipientPublicKey,
) -> Result<(KemCiphertext, KemSharedSecret)> {
    let algorithm = recipient.algorithm();
    let (pk_x, pk_m) = recipient.components();
    let mut ct = Vec::with_capacity(algorithm.ciphertext_len());
    let mut ss_x = Zeroizing::new(Vec::new());
    let mut ss_m = Zeroizing::new(Vec::new());
    if algorithm.has_x25519() {
        let mut eph = Zeroizing::new([0u8; X25519_LEN]);
        rng.fill_bytes(eph.as_mut_slice())?;
        ct.extend_from_slice(&x25519_public(&eph));
        ss_x.extend_from_slice(x25519_dh(&eph, pk_x)?.as_slice());
    }
    if let Some(level) = algorithm.mlkem_level() {
        let mut op_rng = crate::rng_bridge::operation_rng(rng)?;
        let (c, s) = mlkem_encapsulate(level, pk_m, &mut op_rng)?;
        ct.extend_from_slice(&c);
        ss_m.extend_from_slice(s.as_slice());
    }
    let ciphertext = KemCiphertext::from_bytes(algorithm, &ct)?;
    let (ct_x, ct_m) = ciphertext.components();
    let ss = combine(&CombinerInput {
        algorithm,
        ss_x25519: &ss_x,
        ss_mlkem: &ss_m,
        ct_x25519: ct_x,
        ct_mlkem: ct_m,
        pk_x25519: pk_x,
        pk_mlkem: pk_m,
    })?;
    Ok((ciphertext, KemSharedSecret(ss)))
}

/// Something that holds a decapsulation key: an in-memory
/// [`RecipientSecretKey`], a key in a [`crate::keystore::KeyBackend`], or
/// (in adapter crates) a hardware module. Object-safe.
pub trait Decapsulator: Send + Sync {
    /// The algorithm.
    fn algorithm(&self) -> KemAlgorithm;

    /// The id of the recipient public key.
    fn key_id(&self) -> PublicKeyId;

    /// The recipient public key.
    ///
    /// # Errors
    ///
    /// Implementation-specific (a remote backend may fail to fetch it).
    fn public_key(&self) -> Result<RecipientPublicKey>;

    /// Recovers the combined shared secret from a KEM ciphertext.
    ///
    /// A tampered ML-KEM ciphertext yields an unrelated secret (implicit
    /// rejection), detected later by the AEAD.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a ciphertext of another algorithm or a
    /// low-order X25519 point; backend-specific errors.
    fn decapsulate(&self, ciphertext: &KemCiphertext) -> Result<KemSharedSecret>;
}

/// A recipient's private decryption key.
///
/// Secret material: the X25519 scalar (32 bytes) and/or the ML-KEM-768
/// seed `d || z` (64 bytes). Zeroised on drop, redacted in `Debug`.
///
/// # Secret key byte layout (version 1)
///
/// | Offset | Length | Field |
/// |---|---|---|
/// | 0 | 4 | magic `"LGDK"` |
/// | 4 | 1 | format version `0x01` |
/// | 5 | 1 | algorithm id |
/// | 6 | 32 / 64 / 96 | X25519 scalar, then ML-KEM seed `d‖z` |
///
/// # Example
///
/// ```
/// use legalis_crypto::kem::{KemAlgorithm, RecipientSecretKey};
///
/// let sk = RecipientSecretKey::generate(KemAlgorithm::X25519MlKem768)?;
/// let restored = RecipientSecretKey::from_secret_bytes(sk.export_secret().expose())?;
/// assert_eq!(restored.public_key(), sk.public_key());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub struct RecipientSecretKey {
    algorithm: KemAlgorithm,
    x25519: Option<Zeroizing<[u8; X25519_LEN]>>,
    mlkem_seed: Option<Zeroizing<[u8; MLKEM_SEED_LEN]>>,
    public: RecipientPublicKey,
}

impl RecipientSecretKey {
    /// A fresh key from the system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn generate(algorithm: KemAlgorithm) -> Result<Self> {
        Self::generate_with(algorithm, &mut SystemRandom)
    }

    /// A fresh key from `rng`.
    ///
    /// # Errors
    ///
    /// As for [`RecipientSecretKey::generate`].
    pub fn generate_with(algorithm: KemAlgorithm, rng: &mut dyn SecureRandom) -> Result<Self> {
        let mut secret = Zeroizing::new(vec![0u8; algorithm.secret_len()]);
        rng.fill_bytes(&mut secret)?;
        Self::from_secret_material(algorithm, &secret)
    }

    fn from_secret_material(algorithm: KemAlgorithm, secret: &[u8]) -> Result<Self> {
        if secret.len() != algorithm.secret_len() {
            return Err(CryptoError::malformed(
                "recipient secret key",
                format!(
                    "{algorithm} secret must be {} bytes, found {}",
                    algorithm.secret_len(),
                    secret.len()
                ),
            ));
        }
        let mut material = Vec::with_capacity(algorithm.public_key_len());
        let mut offset = 0;
        let mut x25519 = None;
        let mut mlkem_seed = None;
        if algorithm.has_x25519() {
            let mut s = Zeroizing::new([0u8; X25519_LEN]);
            s.copy_from_slice(&secret[..X25519_LEN]);
            material.extend_from_slice(&x25519_public(&s));
            x25519 = Some(s);
            offset = X25519_LEN;
        }
        if let Some(level) = algorithm.mlkem_level() {
            let mut s = Zeroizing::new([0u8; MLKEM_SEED_LEN]);
            s.copy_from_slice(&secret[offset..offset + MLKEM_SEED_LEN]);
            material.extend_from_slice(&mlkem_public_from_seed(level, &s));
            mlkem_seed = Some(s);
        }
        let public = RecipientPublicKey::from_material(algorithm, material)?;
        Ok(Self {
            algorithm,
            x25519,
            mlkem_seed,
            public,
        })
    }

    /// Parses the secret encoding written by
    /// [`RecipientSecretKey::export_secret`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`], [`CryptoError::UnsupportedVersion`] or
    /// [`CryptoError::UnsupportedAlgorithm`] for a bad encoding.
    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("recipient secret key", bytes);
        r.header(&RECIPIENT_SECRET_KEY_MAGIC, KEM_FORMAT_VERSION)?;
        let algorithm = KemAlgorithm::from_id(r.u8()?)?;
        let secret = r.take(algorithm.secret_len())?;
        r.finish()?;
        Self::from_secret_material(algorithm, secret)
    }

    /// The secret encoding. Whoever holds it can decrypt everything sent to
    /// this key.
    #[must_use]
    pub fn export_secret(&self) -> SecretBytes {
        let mut out = Vec::with_capacity(6 + self.algorithm.secret_len());
        out.extend_from_slice(&RECIPIENT_SECRET_KEY_MAGIC);
        out.push(KEM_FORMAT_VERSION);
        out.push(self.algorithm.id());
        if let Some(s) = &self.x25519 {
            out.extend_from_slice(s.as_slice());
        }
        if let Some(s) = &self.mlkem_seed {
            out.extend_from_slice(s.as_slice());
        }
        SecretBytes::from_vec(out)
    }

    /// The algorithm.
    #[must_use]
    pub fn algorithm(&self) -> KemAlgorithm {
        self.algorithm
    }

    /// The matching public key.
    #[must_use]
    pub fn public_key(&self) -> &RecipientPublicKey {
        &self.public
    }

    /// The key id.
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        self.public.key_id()
    }
}

impl Decapsulator for RecipientSecretKey {
    fn algorithm(&self) -> KemAlgorithm {
        self.algorithm
    }

    fn key_id(&self) -> PublicKeyId {
        self.public.key_id()
    }

    fn public_key(&self) -> Result<RecipientPublicKey> {
        Ok(self.public.clone())
    }

    fn decapsulate(&self, ciphertext: &KemCiphertext) -> Result<KemSharedSecret> {
        if ciphertext.algorithm() != self.algorithm {
            return Err(CryptoError::malformed(
                "KEM ciphertext",
                format!(
                    "ciphertext is {} but the key is {}",
                    ciphertext.algorithm(),
                    self.algorithm
                ),
            ));
        }
        let (ct_x, ct_m) = ciphertext.components();
        let (pk_x, pk_m) = self.public.components();
        let mut ss_x = Zeroizing::new(Vec::new());
        let mut ss_m = Zeroizing::new(Vec::new());
        if let Some(s) = &self.x25519 {
            ss_x.extend_from_slice(x25519_dh(s, ct_x)?.as_slice());
        }
        if let (Some(s), Some(level)) = (&self.mlkem_seed, self.algorithm.mlkem_level()) {
            ss_m.extend_from_slice(mlkem_decapsulate(level, s, ct_m)?.as_slice());
        }
        let ss = combine(&CombinerInput {
            algorithm: self.algorithm,
            ss_x25519: &ss_x,
            ss_mlkem: &ss_m,
            ct_x25519: ct_x,
            ct_mlkem: ct_m,
            pk_x25519: pk_x,
            pk_mlkem: pk_m,
        })?;
        Ok(KemSharedSecret(ss))
    }
}

impl fmt::Debug for RecipientSecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "RecipientSecretKey({}, {}, redacted)",
            self.algorithm,
            self.key_id()
        )
    }
}

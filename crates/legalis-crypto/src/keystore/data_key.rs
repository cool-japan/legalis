//! Symmetric data keys held by a key store: their public descriptor, and
//! sealing, opening and envelope encryption with them.

use std::fmt;

use crate::aead::{AeadAlgorithm, Envelope, KeyId, SymmetricKey, open, seal};
use crate::codec::Reader;
use crate::error::{CryptoError, Result};
use crate::hash::frame;
use crate::secret::SecretBytes;
use crate::sign::PublicKeyId;

/// Magic bytes of a data-key descriptor: `"LGDI"` (data-key identity).
pub const DATA_KEY_MAGIC: [u8; 4] = *b"LGDI";
/// Format version of data-key descriptors.
const DATA_KEY_VERSION: u8 = 1;

/// The longest wrapped data key [`GeneratedDataKey::new`] accepts (64 KiB;
/// cloud key services return a few hundred bytes).
pub const MAX_WRAPPED_DATA_KEY_LEN: usize = 64 * 1024;
/// Domain of [`crate::keystore::KeyBackend::seal`] associated data.
const SEAL_TAG: &[u8] = b"legalis-crypto/keystore/seal/v1";
/// Domain of wrapped data keys ([`crate::keystore::KeyBackend::generate_data_key`]).
const DATA_KEY_TAG: &[u8] = b"legalis-crypto/keystore/data-key/v1";

/// The public identity of a symmetric 256-bit data key held by a key store.
/// The key itself never leaves the store.
///
/// # Byte layout (version 1)
///
/// | Offset | Length | Field |
/// |---|---|---|
/// | 0 | 4 | magic `"LGDI"` |
/// | 4 | 1 | version `0x01` |
/// | 5 | 1 | AEAD algorithm id ([`AeadAlgorithm::id`]) |
/// | 6 | 32 | random handle, drawn when the key is generated |
///
/// The key id is the crate's [`PublicKeyId`] transcript over these 38
/// bytes; the descriptor says nothing about the key bytes.
///
/// # Example
///
/// ```
/// use legalis_crypto::keystore::{KeyBackend, KeySpec, MemoryKeyStore};
/// use legalis_crypto::aead::AeadAlgorithm;
///
/// let store = MemoryKeyStore::new();
/// let info = store.generate(KeySpec::DataKey(AeadAlgorithm::default()))?;
/// let descriptor = info.public_key().as_data_key().cloned();
/// assert_eq!(descriptor.map(|d| d.algorithm()), Some(AeadAlgorithm::XChaCha20Poly1305));
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct DataKeyDescriptor {
    algorithm: AeadAlgorithm,
    handle: [u8; 32],
    id: PublicKeyId,
}

impl DataKeyDescriptor {
    pub(crate) fn new(algorithm: AeadAlgorithm, handle: [u8; 32]) -> Result<Self> {
        let mut d = Self {
            algorithm,
            handle,
            id: PublicKeyId::from_bytes([0; 32]),
        };
        d.id = PublicKeyId::of_encoding(&d.to_bytes())?;
        Ok(d)
    }

    pub(crate) fn generate(algorithm: AeadAlgorithm) -> Result<Self> {
        let mut handle = [0u8; 32];
        crate::rand::fill_random(&mut handle)?;
        Self::new(algorithm, handle)
    }

    /// Parses the encoded descriptor.
    ///
    /// # Errors
    ///
    /// [`crate::CryptoError::Malformed`], [`crate::CryptoError::UnsupportedVersion`] or
    /// [`crate::CryptoError::UnsupportedAlgorithm`] for a bad encoding.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("data-key descriptor", bytes);
        r.header(&DATA_KEY_MAGIC, DATA_KEY_VERSION)?;
        let algorithm = AeadAlgorithm::from_id(r.u8()?)?;
        let handle = r.array()?;
        r.finish()?;
        Self::new(algorithm, handle)
    }

    /// The encoded descriptor (see the type documentation).
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(38);
        out.extend_from_slice(&DATA_KEY_MAGIC);
        out.push(DATA_KEY_VERSION);
        out.push(self.algorithm.id());
        out.extend_from_slice(&self.handle);
        out
    }

    /// The AEAD the key is bound to.
    #[must_use]
    pub fn algorithm(&self) -> AeadAlgorithm {
        self.algorithm
    }

    /// The key id.
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        self.id
    }

    fn envelope_key_id(&self) -> Result<KeyId> {
        self.id.to_aead_key_id()
    }
}

impl fmt::Debug for DataKeyDescriptor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DataKeyDescriptor({}, {})", self.algorithm, self.id)
    }
}

/// A fresh data-encryption key from
/// [`crate::keystore::KeyBackend::generate_data_key`]: the plaintext key, to
/// use now and then drop, and the same key wrapped under the store's key,
/// to keep next to the data.
pub struct GeneratedDataKey {
    key: SymmetricKey,
    wrapped: Vec<u8>,
}

impl GeneratedDataKey {
    /// A data key and its wrapped form, for a [`super::KeyBackend`]
    /// implemented outside this crate (a remote key service returns its
    /// own wrapped format, which only that backend's
    /// [`super::KeyBackend::decrypt_data_key`] reads).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an empty wrapped form;
    /// [`CryptoError::LimitExceeded`] above [`MAX_WRAPPED_DATA_KEY_LEN`].
    pub fn new(key: SymmetricKey, wrapped: Vec<u8>) -> Result<Self> {
        if wrapped.is_empty() {
            return Err(CryptoError::malformed("wrapped data key", "empty"));
        }
        if wrapped.len() > MAX_WRAPPED_DATA_KEY_LEN {
            return Err(CryptoError::limit("wrapped data key too long"));
        }
        Ok(Self { key, wrapped })
    }

    /// The plaintext data key (zeroised on drop).
    #[must_use]
    pub fn key(&self) -> &SymmetricKey {
        &self.key
    }

    /// The wrapped data key, in the backend's format: an [`Envelope`]
    /// (`LGAE…`) under the store key for this crate's stores.
    #[must_use]
    pub fn wrapped(&self) -> &[u8] {
        &self.wrapped
    }

    /// Both parts.
    #[must_use]
    pub fn into_parts(self) -> (SymmetricKey, Vec<u8>) {
        (self.key, self.wrapped)
    }
}

impl fmt::Debug for GeneratedDataKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "GeneratedDataKey(redacted, {} wrapped bytes)",
            self.wrapped.len()
        )
    }
}

fn bound(tag: &[u8], associated_data: &[u8]) -> Vec<u8> {
    let mut aad = Vec::with_capacity(associated_data.len() + 64);
    frame(&mut aad, tag);
    frame(&mut aad, associated_data);
    aad
}

/// Seals `plaintext` under a stored data key: an [`Envelope`] whose key id
/// is the data key's id and whose associated data is
/// `F("legalis-crypto/keystore/seal/v1") || F(associated_data)`.
pub(crate) fn seal_with(
    descriptor: &DataKeyDescriptor,
    key: &SymmetricKey,
    plaintext: &[u8],
    associated_data: &[u8],
) -> Result<Vec<u8>> {
    let env = seal(
        key,
        &descriptor.envelope_key_id()?,
        plaintext,
        &bound(SEAL_TAG, associated_data),
    )?;
    Ok(env.to_bytes())
}

/// Opens what [`seal_with`] produced.
pub(crate) fn open_with(
    descriptor: &DataKeyDescriptor,
    key: &SymmetricKey,
    sealed: &[u8],
    associated_data: &[u8],
) -> Result<SecretBytes> {
    let env = Envelope::from_bytes(sealed)?;
    Ok(SecretBytes::from_vec(open(
        key,
        &descriptor.envelope_key_id()?,
        &env,
        &bound(SEAL_TAG, associated_data),
    )?))
}

/// A fresh data-encryption key of the store key's algorithm, wrapped under
/// the store key with associated data
/// `F("legalis-crypto/keystore/data-key/v1") || F(context)`.
pub(crate) fn generate_data_key_with(
    descriptor: &DataKeyDescriptor,
    key: &SymmetricKey,
    context: &[u8],
) -> Result<GeneratedDataKey> {
    let dek = SymmetricKey::generate(descriptor.algorithm)?;
    let env = seal(
        key,
        &descriptor.envelope_key_id()?,
        dek.expose_secret(),
        &bound(DATA_KEY_TAG, context),
    )?;
    Ok(GeneratedDataKey {
        key: dek,
        wrapped: env.to_bytes(),
    })
}

/// Unwraps a data key made by [`generate_data_key_with`].
pub(crate) fn decrypt_data_key_with(
    descriptor: &DataKeyDescriptor,
    key: &SymmetricKey,
    wrapped: &[u8],
    context: &[u8],
) -> Result<SymmetricKey> {
    let env = Envelope::from_bytes(wrapped)?;
    let plain = zeroize::Zeroizing::new(open(
        key,
        &descriptor.envelope_key_id()?,
        &env,
        &bound(DATA_KEY_TAG, context),
    )?);
    SymmetricKey::from_slice(descriptor.algorithm, &plain)
}

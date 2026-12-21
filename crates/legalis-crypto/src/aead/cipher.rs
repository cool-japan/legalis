//! Sealing and opening envelopes with a single key.

use oxicrypto_aead::{Aes256Gcm, XChaCha20Poly1305};
use oxicrypto_core::Aead;

use super::algorithm::{AeadAlgorithm, TAG_LEN};
use super::envelope::Envelope;
use super::key::SymmetricKey;
use super::key_id::KeyId;
use crate::error::{CryptoError, Result};

fn backend(algorithm: AeadAlgorithm) -> &'static dyn Aead {
    match algorithm {
        AeadAlgorithm::XChaCha20Poly1305 => &XChaCha20Poly1305,
        AeadAlgorithm::Aes256Gcm => &Aes256Gcm,
    }
}

/// Raw AEAD seal with a caller-chosen nonce. Crate-private: public callers
/// never choose nonces. Used by [`seal`] and by the known-answer tests.
pub(crate) fn seal_raw(
    algorithm: AeadAlgorithm,
    key: &[u8; 32],
    nonce: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>> {
    if plaintext.len() as u64 > algorithm.max_plaintext_len() {
        return Err(CryptoError::limit(format!(
            "{algorithm} plaintext larger than {} bytes",
            algorithm.max_plaintext_len()
        )));
    }
    backend(algorithm)
        .seal_to_vec(key, nonce, aad, plaintext)
        .map_err(|e| CryptoError::from_backend("AEAD seal", e))
}

/// Raw AEAD open. Any authentication failure is
/// [`CryptoError::VerificationFailed`].
pub(crate) fn open_raw(
    algorithm: AeadAlgorithm,
    key: &[u8; 32],
    nonce: &[u8],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>> {
    if ciphertext.len() < TAG_LEN {
        return Err(CryptoError::malformed(
            "AEAD ciphertext",
            "shorter than the tag",
        ));
    }
    backend(algorithm)
        .open_to_vec(key, nonce, aad, ciphertext)
        .map_err(|e| match e {
            oxicrypto_core::CryptoError::InvalidTag => {
                CryptoError::verification("AEAD authentication tag")
            }
            other => CryptoError::from_backend("AEAD open", other),
        })
}

/// Encrypts `plaintext` under `key`, labelling the envelope with `key_id`,
/// with a fresh random nonce and `associated_data` bound to the result.
///
/// # Errors
///
/// [`CryptoError::LimitExceeded`] for a plaintext over the algorithm's
/// limit; [`CryptoError::RandomnessUnavailable`] if no nonce can be drawn.
pub fn seal(
    key: &SymmetricKey,
    key_id: &KeyId,
    plaintext: &[u8],
    associated_data: &[u8],
) -> Result<Envelope> {
    let algorithm = key.algorithm();
    let nonce = crate::rand::random_bytes(algorithm.nonce_len())?;
    // The AAD covers the header, which includes the nonce, so build the
    // envelope shell first.
    let shell = Envelope::new(algorithm, key_id.clone(), nonce, Vec::new());
    let aad = shell.bound_aad(associated_data);
    let ciphertext = seal_raw(
        algorithm,
        key.expose_secret(),
        shell.nonce(),
        &aad,
        plaintext,
    )?;
    Ok(Envelope::new(
        algorithm,
        key_id.clone(),
        shell.nonce().to_vec(),
        ciphertext,
    ))
}

/// Decrypts an envelope with `key`, which must be the key named `key_id`.
///
/// # Errors
///
/// * [`CryptoError::KeyNotFound`] when the envelope names a different key;
/// * [`CryptoError::Malformed`] when the envelope's algorithm is not the
///   key's;
/// * [`CryptoError::VerificationFailed`] when the ciphertext, header or
///   associated data was altered, or the key is wrong.
pub fn open(
    key: &SymmetricKey,
    key_id: &KeyId,
    envelope: &Envelope,
    associated_data: &[u8],
) -> Result<Vec<u8>> {
    if envelope.key_id() != key_id {
        return Err(CryptoError::KeyNotFound {
            key_id: envelope.key_id().to_string(),
        });
    }
    if envelope.algorithm() != key.algorithm() {
        return Err(CryptoError::malformed(
            "AEAD envelope",
            format!(
                "envelope uses {} but key {} is bound to {}",
                envelope.algorithm(),
                key_id,
                key.algorithm()
            ),
        ));
    }
    let aad = envelope.bound_aad(associated_data);
    open_raw(
        envelope.algorithm(),
        key.expose_secret(),
        envelope.nonce(),
        &aad,
        envelope.ciphertext(),
    )
}

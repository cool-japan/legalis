//! Sealed boxes: public-key encryption to a recipient.

use std::fmt;

use zeroize::Zeroizing;

use super::algorithm::KemAlgorithm;
use super::keys::{
    Decapsulator, KEM_FORMAT_VERSION, KemCiphertext, RecipientPublicKey, encapsulate_with,
};
use crate::aead::{AeadAlgorithm, SymmetricKey, TAG_LEN};
use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};
use crate::hash::frame;
use crate::rand::{SecureRandom, SystemRandom};
use crate::sign::{PublicKeyId, Signature, Signer, Verifier};

/// Magic bytes of a sealed box: `"LGSB"`.
pub const SEALED_BOX_MAGIC: [u8; 4] = *b"LGSB";
/// Domain tag of the AEAD key derivation and associated-data binding.
const BOX_TAG: &str = "legalis-crypto/kem/sealed-box/v1";
/// Domain tag of the sender-signed message.
const SENDER_TAG: &[u8] = b"legalis-crypto/kem/sealed-box/sender/v1";
/// Mode byte of an anonymous box.
const MODE_ANONYMOUS: u8 = 0x01;
/// Mode byte of a sender-authenticated box.
const MODE_AUTHENTICATED: u8 = 0x02;
/// Bytes before the KEM ciphertext.
const FIXED_HEADER_LEN: usize = 40;

/// A message encrypted to one recipient public key.
///
/// # Byte layout (version 1)
///
/// | Offset | Length | Field |
/// |---|---|---|
/// | 0 | 4 | magic `"LGSB"` |
/// | 4 | 1 | format version `0x01` |
/// | 5 | 1 | KEM algorithm id ([`KemAlgorithm::id`]) |
/// | 6 | 1 | AEAD algorithm id ([`AeadAlgorithm::id`]) |
/// | 7 | 1 | mode: `0x01` anonymous, `0x02` sender-authenticated |
/// | 8 | 32 | recipient key id ([`PublicKeyId`]) |
/// | 40 | c | KEM ciphertext ([`KemAlgorithm::ciphertext_len`]) |
/// | 40+c | n | AEAD nonce ([`AeadAlgorithm::nonce_len`]) |
/// | 40+c+n | ≥16 | AEAD ciphertext and tag |
///
/// The *header* is every byte before the AEAD ciphertext.
///
/// * AEAD key = [`SymmetricKey::derive`]`(aead, ikm = KEM shared secret,
///   salt = "", context = "legalis-crypto/kem/sealed-box/v1")`.
/// * AEAD associated data = `F("legalis-crypto/kem/sealed-box/v1") ||
///   F(header) || F(caller associated data)`, so every header field and the
///   caller's associated data are authenticated.
/// * Sender-authenticated mode (sign-then-encrypt): the AEAD plaintext is
///   `u32be(len(sig)) || sig || plaintext`, where `sig` is a
///   [`crate::sign::Signature`] under the caller's context over
///   `F("legalis-crypto/kem/sealed-box/sender/v1") || F(recipient key id) ||
///   F(KEM name) || F(AEAD name) || F(associated data) || F(plaintext)`.
///   Binding the recipient means a recipient cannot re-encrypt the signed
///   message to a third party as if the sender had addressed it to them.
///
/// Text form: unpadded base64url.
///
/// # Example
///
/// ```
/// use legalis_crypto::kem::{open, seal, KemAlgorithm, RecipientSecretKey, SealedBox};
///
/// let recipient = RecipientSecretKey::generate(KemAlgorithm::default())?;
/// let sealed = seal(recipient.public_key(), b"case file", b"case/42")?;
/// let stored = sealed.to_string();
/// let parsed: SealedBox = stored.parse()?;
/// assert_eq!(open(&recipient, &parsed, b"case/42")?, b"case file");
/// assert!(open(&recipient, &parsed, b"case/43").is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct SealedBox {
    kem: KemAlgorithm,
    aead: AeadAlgorithm,
    mode: u8,
    recipient: PublicKeyId,
    kem_ciphertext: Vec<u8>,
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
}

impl SealedBox {
    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for bad magic, truncation, an unknown mode
    /// or a ciphertext shorter than the tag;
    /// [`CryptoError::UnsupportedVersion`] / [`CryptoError::UnsupportedAlgorithm`]
    /// for unknown header bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("sealed box", bytes);
        r.header(&SEALED_BOX_MAGIC, KEM_FORMAT_VERSION)?;
        let kem = KemAlgorithm::from_id(r.u8()?)?;
        let aead = AeadAlgorithm::from_id(r.u8()?)?;
        let mode = r.u8()?;
        if mode != MODE_ANONYMOUS && mode != MODE_AUTHENTICATED {
            return Err(CryptoError::malformed(
                "sealed box",
                format!("unknown mode 0x{mode:02x}"),
            ));
        }
        let recipient = PublicKeyId::from_bytes(r.array()?);
        let kem_ciphertext = r.take(kem.ciphertext_len())?.to_vec();
        let nonce = r.take(aead.nonce_len())?.to_vec();
        let ciphertext = r.rest().to_vec();
        if ciphertext.len() < TAG_LEN {
            return Err(CryptoError::malformed(
                "sealed box",
                "ciphertext shorter than the tag",
            ));
        }
        Ok(Self {
            kem,
            aead,
            mode,
            recipient,
            kem_ciphertext,
            nonce,
            ciphertext,
        })
    }

    fn header(&self) -> Vec<u8> {
        let mut out =
            Vec::with_capacity(FIXED_HEADER_LEN + self.kem_ciphertext.len() + self.nonce.len());
        out.extend_from_slice(&SEALED_BOX_MAGIC);
        out.push(KEM_FORMAT_VERSION);
        out.push(self.kem.id());
        out.push(self.aead.id());
        out.push(self.mode);
        out.extend_from_slice(self.recipient.as_bytes());
        out.extend_from_slice(&self.kem_ciphertext);
        out.extend_from_slice(&self.nonce);
        out
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.header();
        out.extend_from_slice(&self.ciphertext);
        out
    }

    /// The KEM algorithm.
    #[must_use]
    pub fn kem_algorithm(&self) -> KemAlgorithm {
        self.kem
    }

    /// The AEAD algorithm.
    #[must_use]
    pub fn aead_algorithm(&self) -> AeadAlgorithm {
        self.aead
    }

    /// The id of the recipient key the box is addressed to.
    #[must_use]
    pub fn recipient_key_id(&self) -> PublicKeyId {
        self.recipient
    }

    /// `true` when the box carries a sender signature (open it with
    /// [`open_authenticated`]).
    #[must_use]
    pub fn is_sender_authenticated(&self) -> bool {
        self.mode == MODE_AUTHENTICATED
    }

    fn bound_aad(&self, associated_data: &[u8]) -> Vec<u8> {
        let header = self.header();
        let mut aad = Vec::with_capacity(header.len() + associated_data.len() + 64);
        frame(&mut aad, BOX_TAG.as_bytes());
        frame(&mut aad, &header);
        frame(&mut aad, associated_data);
        aad
    }
}

impl fmt::Debug for SealedBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "SealedBox({}, {}, to {}, {} bytes{})",
            self.kem,
            self.aead,
            self.recipient,
            self.ciphertext.len(),
            if self.is_sender_authenticated() {
                ", sender-authenticated"
            } else {
                ""
            }
        )
    }
}

base64url_text_impls!(SealedBox, "a base64url-encoded sealed box");

fn seal_inner(
    rng: &mut dyn SecureRandom,
    recipient: &RecipientPublicKey,
    mode: u8,
    inner_plaintext: &[u8],
    associated_data: &[u8],
) -> Result<SealedBox> {
    let aead = AeadAlgorithm::default();
    let (kem_ct, ss) = encapsulate_with(rng, recipient)?;
    let key = SymmetricKey::derive(aead, ss.expose(), b"", BOX_TAG)?;
    let mut nonce = vec![0u8; aead.nonce_len()];
    rng.fill_bytes(&mut nonce)?;
    let mut sealed = SealedBox {
        kem: recipient.algorithm(),
        aead,
        mode,
        recipient: recipient.key_id(),
        kem_ciphertext: kem_ct.as_bytes().to_vec(),
        nonce,
        ciphertext: Vec::new(),
    };
    let aad = sealed.bound_aad(associated_data);
    sealed.ciphertext = crate::aead::cipher_seal_raw(
        aead,
        key.expose_secret(),
        &sealed.nonce,
        &aad,
        inner_plaintext,
    )?;
    Ok(sealed)
}

fn open_inner(
    recipient: &dyn Decapsulator,
    sealed: &SealedBox,
    associated_data: &[u8],
) -> Result<Zeroizing<Vec<u8>>> {
    if sealed.recipient != recipient.key_id() {
        return Err(CryptoError::KeyNotFound {
            key_id: sealed.recipient.to_string(),
        });
    }
    if sealed.kem != recipient.algorithm() {
        return Err(CryptoError::malformed(
            "sealed box",
            format!(
                "box uses {} but the recipient key is {}",
                sealed.kem,
                recipient.algorithm()
            ),
        ));
    }
    let kem_ct = KemCiphertext::from_bytes(sealed.kem, &sealed.kem_ciphertext)?;
    let ss = recipient.decapsulate(&kem_ct)?;
    let key = SymmetricKey::derive(sealed.aead, ss.expose(), b"", BOX_TAG)?;
    let aad = sealed.bound_aad(associated_data);
    Ok(Zeroizing::new(crate::aead::cipher_open_raw(
        sealed.aead,
        key.expose_secret(),
        &sealed.nonce,
        &aad,
        &sealed.ciphertext,
    )?))
}

fn sender_message(
    recipient: PublicKeyId,
    kem: KemAlgorithm,
    aead: AeadAlgorithm,
    associated_data: &[u8],
    plaintext: &[u8],
) -> Vec<u8> {
    let mut m = Vec::with_capacity(plaintext.len() + associated_data.len() + 160);
    frame(&mut m, SENDER_TAG);
    frame(&mut m, recipient.as_bytes());
    frame(&mut m, kem.name().as_bytes());
    frame(&mut m, aead.name().as_bytes());
    frame(&mut m, associated_data);
    frame(&mut m, plaintext);
    m
}

/// Encrypts `plaintext` to `recipient` without identifying the sender.
///
/// # Errors
///
/// [`CryptoError::RandomnessUnavailable`]; [`CryptoError::LimitExceeded`]
/// for a plaintext over the AEAD limit; [`CryptoError::Malformed`] for a
/// low-order X25519 recipient key.
pub fn seal(
    recipient: &RecipientPublicKey,
    plaintext: &[u8],
    associated_data: &[u8],
) -> Result<SealedBox> {
    seal_with(&mut SystemRandom, recipient, plaintext, associated_data)
}

/// As [`seal`], drawing randomness from `rng`.
///
/// # Errors
///
/// As for [`seal`].
pub fn seal_with(
    rng: &mut dyn SecureRandom,
    recipient: &RecipientPublicKey,
    plaintext: &[u8],
    associated_data: &[u8],
) -> Result<SealedBox> {
    seal_inner(rng, recipient, MODE_ANONYMOUS, plaintext, associated_data)
}

/// Signs, then encrypts: the recipient learns and can verify who sent the
/// message. `context` is the sender signature's domain-separation context.
///
/// # Errors
///
/// As for [`seal`], plus the signer's errors.
///
/// # Example
///
/// ```
/// use std::time::SystemTime;
/// use legalis_crypto::kem::{open_authenticated, seal_authenticated, KemAlgorithm, RecipientSecretKey};
/// use legalis_crypto::sign::{SignatureAlgorithm, SigningKey, TrustStore, Validity};
///
/// let sender = SigningKey::generate(SignatureAlgorithm::default())?;
/// let recipient = RecipientSecretKey::generate(KemAlgorithm::default())?;
/// let sealed = seal_authenticated(recipient.public_key(), &sender, "legalis/x/notice/v1", b"hi", b"")?;
///
/// let mut trusted = TrustStore::new();
/// trusted.insert(sender.public_key().clone(), Validity::unbounded())?;
/// let (plaintext, from) = open_authenticated(
///     &recipient, &trusted.at(SystemTime::now()), "legalis/x/notice/v1", &sealed, b"")?;
/// assert_eq!(plaintext, b"hi");
/// assert_eq!(from, sender.key_id());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub fn seal_authenticated(
    recipient: &RecipientPublicKey,
    sender: &dyn Signer,
    context: &str,
    plaintext: &[u8],
    associated_data: &[u8],
) -> Result<SealedBox> {
    let aead = AeadAlgorithm::default();
    let message = sender_message(
        recipient.key_id(),
        recipient.algorithm(),
        aead,
        associated_data,
        plaintext,
    );
    let sig = sender.sign(context, &message)?.to_bytes();
    let sig_len = u32::try_from(sig.len()).map_err(|_| CryptoError::limit("signature too long"))?;
    let mut inner = Zeroizing::new(Vec::with_capacity(4 + sig.len() + plaintext.len()));
    inner.extend_from_slice(&sig_len.to_be_bytes());
    inner.extend_from_slice(&sig);
    inner.extend_from_slice(plaintext);
    seal_inner(
        &mut SystemRandom,
        recipient,
        MODE_AUTHENTICATED,
        &inner,
        associated_data,
    )
}

/// Decrypts an anonymous sealed box.
///
/// # Errors
///
/// * [`CryptoError::KeyNotFound`] when the box is addressed to another key;
/// * [`CryptoError::Malformed`] for a sender-authenticated box (use
///   [`open_authenticated`]) or a KEM algorithm mismatch;
/// * [`CryptoError::VerificationFailed`] when the box, its header or the
///   associated data was altered, or the key is wrong.
pub fn open(
    recipient: &dyn Decapsulator,
    sealed: &SealedBox,
    associated_data: &[u8],
) -> Result<Vec<u8>> {
    if sealed.is_sender_authenticated() {
        return Err(CryptoError::malformed(
            "sealed box",
            "the box is sender-authenticated: open it with open_authenticated",
        ));
    }
    Ok(open_inner(recipient, sealed, associated_data)?.to_vec())
}

/// Decrypts a sender-authenticated box and verifies the sender's signature
/// with `sender` (a [`crate::sign::PublicKey`] or a trust store view).
/// Returns the plaintext and the id of the key that signed it.
///
/// # Errors
///
/// As for [`open`] (with the modes swapped), plus the verifier's errors:
/// [`CryptoError::VerificationFailed`], [`CryptoError::KeyNotFound`],
/// [`CryptoError::KeyUnusable`].
pub fn open_authenticated(
    recipient: &dyn Decapsulator,
    sender: &dyn Verifier,
    context: &str,
    sealed: &SealedBox,
    associated_data: &[u8],
) -> Result<(Vec<u8>, PublicKeyId)> {
    if !sealed.is_sender_authenticated() {
        return Err(CryptoError::malformed(
            "sealed box",
            "the box is anonymous: it carries no sender signature",
        ));
    }
    let inner = open_inner(recipient, sealed, associated_data)?;
    let mut r = Reader::new("sealed box sender block", &inner);
    let sig_len = usize::try_from(r.u32()?)
        .map_err(|_| CryptoError::malformed("sealed box sender block", "length overflow"))?;
    let sig = Signature::from_bytes(r.take(sig_len)?)?;
    let plaintext = r.rest();
    let message = sender_message(
        sealed.recipient,
        sealed.kem,
        sealed.aead,
        associated_data,
        plaintext,
    );
    let from = sender.verify(context, &message, &sig)?;
    Ok((plaintext.to_vec(), from))
}

/// Raw access for the forwarding-attack test.
#[cfg(test)]
pub(super) mod tests_support {
    use super::*;

    /// Decrypts the AEAD layer without interpreting the sender block.
    pub(crate) fn open_raw_inner(
        recipient: &dyn Decapsulator,
        sealed: &SealedBox,
        associated_data: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>> {
        open_inner(recipient, sealed, associated_data)
    }

    /// Seals an arbitrary inner block in sender-authenticated mode.
    pub(crate) fn seal_raw_authenticated(
        recipient: &RecipientPublicKey,
        inner: &[u8],
        associated_data: &[u8],
    ) -> Result<SealedBox> {
        seal_inner(
            &mut SystemRandom,
            recipient,
            MODE_AUTHENTICATED,
            inner,
            associated_data,
        )
    }
}

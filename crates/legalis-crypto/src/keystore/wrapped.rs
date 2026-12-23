//! The wrapped-key file format of [`super::SoftwareKeyStore`].

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::backend::{KeyInfo, KeyStatus, PublicKeyMaterial, StoredSecret};
use super::data_key::DataKeyDescriptor;
use crate::aead::{AeadAlgorithm, SymmetricKey, cipher_open_raw, cipher_seal_raw};
use crate::classical::{ClassicalKeyType, ClassicalPrivateKey, ClassicalPublicKey};
use crate::codec::{Reader, put_bytes_u32};
use crate::error::{CryptoError, Result};
use crate::hash::frame;
use crate::kdf::PasswordKeySpec;
use crate::kem::{RecipientPublicKey, RecipientSecretKey};
use crate::sign::{PublicKey, PublicKeyId, SigningKey};

/// Magic bytes of a wrapped key file: `"LGWK"`.
pub const WRAPPED_KEY_MAGIC: [u8; 4] = *b"LGWK";
/// Newest format version of wrapped key files. Version 1 is still written
/// for signing and encryption keys without a rotation predecessor (so a
/// store that does not use the new features stays readable by older
/// releases); version 2 for classical keys, data keys and rotated keys.
/// Both versions are read.
pub const WRAPPED_KEY_VERSION: u8 = 2;
/// The first format version, still read and written.
pub const WRAPPED_KEY_VERSION_1: u8 = 1;
/// Domain tag of the associated-data binding.
const WRAP_TAG: &[u8] = b"legalis-crypto/keystore/wrapped-key/v1";
/// The key-wrapping AEAD.
const WRAP_AEAD: AeadAlgorithm = AeadAlgorithm::XChaCha20Poly1305;
const KIND_SIGNING: u8 = 0x01;
const KIND_ENCRYPTION: u8 = 0x02;
const KIND_CLASSICAL: u8 = 0x03;
const KIND_DATA_KEY: u8 = 0x04;
const FLAG_RETIRED: u8 = 0x01;
const FLAG_PREDECESSOR: u8 = 0x02;
/// Upper bound of the encoded public key (a hybrid key is under 2 KiB).
const MAX_PUBLIC_LEN: usize = 16 * 1024;
/// Upper bound of the PHC parameter text.
const MAX_SPEC_LEN: usize = 256;

/// A parsed wrapped key file.
pub(crate) struct WrappedKey {
    retired: bool,
    predecessor: Option<PublicKeyId>,
    created_at: u64,
    spec: PasswordKeySpec,
    public: PublicKeyMaterial,
    header: Vec<u8>,
    nonce: Vec<u8>,
    ciphertext: Vec<u8>,
}

fn public_of(kind: u8, encoded: &[u8]) -> Result<PublicKeyMaterial> {
    match kind {
        KIND_SIGNING => Ok(PublicKeyMaterial::Signing(PublicKey::from_bytes(encoded)?)),
        KIND_ENCRYPTION => Ok(PublicKeyMaterial::Encryption(
            RecipientPublicKey::from_bytes(encoded)?,
        )),
        KIND_CLASSICAL => Ok(PublicKeyMaterial::Classical(
            ClassicalPublicKey::from_spki_der(encoded)?,
        )),
        KIND_DATA_KEY => Ok(PublicKeyMaterial::DataKey(DataKeyDescriptor::from_bytes(
            encoded,
        )?)),
        other => Err(CryptoError::malformed(
            "wrapped key file",
            format!("unknown key kind 0x{other:02x}"),
        )),
    }
}

fn kind_and_alg(public: &PublicKeyMaterial) -> (u8, u8) {
    match public {
        PublicKeyMaterial::Signing(k) => (KIND_SIGNING, k.algorithm().id()),
        PublicKeyMaterial::Encryption(k) => (KIND_ENCRYPTION, k.algorithm().id()),
        PublicKeyMaterial::Classical(k) => (
            KIND_CLASSICAL,
            match k.key_type() {
                ClassicalKeyType::EcP256 => 0x01,
                ClassicalKeyType::EcP384 => 0x02,
                ClassicalKeyType::EcP521 => 0x04,
                _ => 0x03,
            },
        ),
        PublicKeyMaterial::DataKey(d) => (KIND_DATA_KEY, d.algorithm().id()),
    }
}

fn bound_aad(header: &[u8]) -> Vec<u8> {
    let mut aad = Vec::with_capacity(header.len() + 64);
    frame(&mut aad, WRAP_TAG);
    frame(&mut aad, header);
    aad
}

/// Encodes and encrypts a key file.
///
/// # Layout (version 1)
///
/// See the [`super`] module documentation.
pub(crate) fn wrap(
    secret: &StoredSecret,
    created_at: u64,
    retired: bool,
    predecessor: Option<PublicKeyId>,
    spec: &PasswordKeySpec,
    kek: &SymmetricKey,
) -> Result<Vec<u8>> {
    let public = secret.public();
    let (kind, alg) = kind_and_alg(&public);
    let version = if kind <= KIND_ENCRYPTION && predecessor.is_none() {
        WRAPPED_KEY_VERSION_1
    } else {
        WRAPPED_KEY_VERSION
    };
    let mut flags = if retired { FLAG_RETIRED } else { 0 };
    if predecessor.is_some() {
        flags |= FLAG_PREDECESSOR;
    }
    let spec_text = spec.to_string();
    let spec_len = u16::try_from(spec_text.len())
        .ok()
        .filter(|&n| usize::from(n) <= MAX_SPEC_LEN)
        .ok_or_else(|| CryptoError::limit("Argon2id parameter text too long"))?;
    let mut out = Vec::with_capacity(4096);
    out.extend_from_slice(&WRAPPED_KEY_MAGIC);
    out.push(version);
    out.push(kind);
    out.push(alg);
    out.push(flags);
    out.extend_from_slice(&created_at.to_be_bytes());
    out.extend_from_slice(public.key_id().as_bytes());
    if let Some(p) = predecessor {
        out.extend_from_slice(p.as_bytes());
    }
    out.extend_from_slice(&spec_len.to_be_bytes());
    out.extend_from_slice(spec_text.as_bytes());
    put_bytes_u32(&mut out, &public.to_bytes())?;
    let nonce = crate::rand::random_bytes(WRAP_AEAD.nonce_len())?;
    out.extend_from_slice(&nonce);
    let aad = bound_aad(&out);
    let ciphertext = cipher_seal_raw(
        WRAP_AEAD,
        kek.expose_secret(),
        &nonce,
        &aad,
        secret.export()?.expose(),
    )?;
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

impl WrappedKey {
    /// Parses a key file without decrypting it.
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("wrapped key file", bytes);
        if r.take(4)? != WRAPPED_KEY_MAGIC {
            return Err(CryptoError::malformed(
                "wrapped key file",
                "bad magic bytes",
            ));
        }
        let version = r.u8()?;
        if version != WRAPPED_KEY_VERSION_1 && version != WRAPPED_KEY_VERSION {
            return Err(CryptoError::UnsupportedVersion {
                what: "wrapped key file",
                version: u32::from(version),
            });
        }
        let kind = r.u8()?;
        let alg = r.u8()?;
        let flags = r.u8()?;
        let known = if version == WRAPPED_KEY_VERSION_1 {
            FLAG_RETIRED
        } else {
            FLAG_RETIRED | FLAG_PREDECESSOR
        };
        if flags & !known != 0 {
            return Err(CryptoError::malformed(
                "wrapped key file",
                format!("unknown flags 0x{flags:02x}"),
            ));
        }
        if version == WRAPPED_KEY_VERSION_1 && kind > KIND_ENCRYPTION {
            return Err(CryptoError::malformed(
                "wrapped key file",
                "version 1 holds only signing and encryption keys",
            ));
        }
        let created_at = r.u64()?;
        let key_id = PublicKeyId::from_bytes(r.array()?);
        let predecessor = if flags & FLAG_PREDECESSOR != 0 {
            Some(PublicKeyId::from_bytes(r.array()?))
        } else {
            None
        };
        let spec_len = usize::from(r.u16()?);
        if spec_len > MAX_SPEC_LEN {
            return Err(CryptoError::malformed(
                "wrapped key file",
                "Argon2id parameter text too long",
            ));
        }
        let spec_text = std::str::from_utf8(r.take(spec_len)?)
            .map_err(|_| CryptoError::malformed("wrapped key file", "parameters not UTF-8"))?;
        let spec: PasswordKeySpec = spec_text.parse()?;
        let public = public_of(kind, r.bytes_u32(MAX_PUBLIC_LEN)?)?;
        if public.key_id() != key_id {
            return Err(CryptoError::malformed(
                "wrapped key file",
                "key id does not match the public key",
            ));
        }
        if kind_and_alg(&public) != (kind, alg) {
            return Err(CryptoError::malformed(
                "wrapped key file",
                "kind or algorithm does not match the public key",
            ));
        }
        let nonce = r.take(WRAP_AEAD.nonce_len())?.to_vec();
        let header = bytes[..r.position()].to_vec();
        let ciphertext = r.rest().to_vec();
        if ciphertext.len() < crate::aead::TAG_LEN {
            return Err(CryptoError::malformed("wrapped key file", "truncated"));
        }
        Ok(Self {
            retired: flags & FLAG_RETIRED != 0,
            predecessor,
            created_at,
            spec,
            public,
            header,
            nonce,
            ciphertext,
        })
    }

    /// The Argon2id parameters and salt of the key-wrapping key.
    pub(crate) fn spec(&self) -> &PasswordKeySpec {
        &self.spec
    }

    /// Creation time in whole seconds since the Unix epoch.
    pub(crate) fn created_at(&self) -> u64 {
        self.created_at
    }

    /// `true` when the retired flag is set.
    pub(crate) fn is_retired(&self) -> bool {
        self.retired
    }

    /// The rotation predecessor recorded in the header.
    pub(crate) fn predecessor(&self) -> Option<PublicKeyId> {
        self.predecessor
    }

    /// Public metadata.
    pub(crate) fn info(&self) -> KeyInfo {
        KeyInfo::new(
            self.public.clone(),
            UNIX_EPOCH + Duration::from_secs(self.created_at),
            if self.retired {
                KeyStatus::Retired
            } else {
                KeyStatus::Active
            },
        )
        .with_predecessor(self.predecessor)
    }

    /// Decrypts the private key and checks it matches the stored public key.
    ///
    /// A wrong passphrase and a tampered file are indistinguishable here:
    /// both are [`CryptoError::VerificationFailed`].
    pub(crate) fn unwrap_secret(&self, kek: &SymmetricKey) -> Result<StoredSecret> {
        let plaintext = zeroize::Zeroizing::new(
            cipher_open_raw(
                WRAP_AEAD,
                kek.expose_secret(),
                &self.nonce,
                &bound_aad(&self.header),
                &self.ciphertext,
            )
            .map_err(|e| {
                if e.is_verification_failure() {
                    CryptoError::verification("wrapped key (wrong passphrase or corrupted file)")
                } else {
                    e
                }
            })?,
        );
        let secret = match &self.public {
            PublicKeyMaterial::Signing(_) => {
                StoredSecret::Signing(SigningKey::from_secret_bytes(&plaintext)?)
            }
            PublicKeyMaterial::Encryption(_) => {
                StoredSecret::Encryption(RecipientSecretKey::from_secret_bytes(&plaintext)?)
            }
            PublicKeyMaterial::Classical(_) => {
                StoredSecret::Classical(ClassicalPrivateKey::from_pkcs8_der(&plaintext)?)
            }
            PublicKeyMaterial::DataKey(d) => StoredSecret::DataKey {
                descriptor: d.clone(),
                key: SymmetricKey::from_slice(d.algorithm(), &plaintext)?,
            },
        };
        if secret.public() != self.public {
            return Err(CryptoError::malformed(
                "wrapped key file",
                "private key does not match the stored public key",
            ));
        }
        Ok(secret)
    }
}

/// Whole seconds since the Unix epoch (0 for a clock before 1970).
pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

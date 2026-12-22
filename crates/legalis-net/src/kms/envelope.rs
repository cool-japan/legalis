//! The byte formats of envelope encryption through a key-management
//! service: a data-encryption key wrapped by the service, stored next to
//! data encrypted locally with the crate's AEAD.
//!
//! # Sealed data (`LGKE`, version 1)
//!
//! | Offset | Length | Field |
//! |---|---|---|
//! | 0 | 4 | magic `"LGKE"` |
//! | 4 | 1 | version `0x01` |
//! | 5 | 1 | service: `0x01` AWS KMS, `0x02` Azure Key Vault |
//! | 6 | 1 | AEAD algorithm id ([`legalis_crypto::aead::AeadAlgorithm`]) |
//! | 7 | 4 | length `W` of the wrapped key, big-endian, at most [`MAX_WRAPPED_KEY_LEN`] |
//! | 11 | W | the data-encryption key as wrapped by the service |
//! | 11+W | rest | an `LGAE` envelope ([`legalis_crypto::aead::Envelope`]) of the plaintext under the data-encryption key |
//!
//! The envelope's key id is the store key's [`PublicKeyId`] in hex, and its
//! associated data is `F("legalis-net/kms/seal/v1") || F(header) ||
//! F(store key id) || F(associated data)`, where the header is every byte
//! before the envelope and `F(x) = u64be(len(x)) || x`. Swapping the
//! wrapped key, the algorithm or the store key therefore fails
//! authentication.
//!
//! # Wrapped data key (`LGKD`, version 1)
//!
//! | Offset | Length | Field |
//! |---|---|---|
//! | 0 | 4 | magic `"LGKD"` |
//! | 4 | 1 | version `0x01` |
//! | 5 | 1 | service, as above |
//! | 6 | 1 | AEAD algorithm id the key is for |
//! | 7 | 4 | length `W`, big-endian |
//! | 11 | W | the wrapped key; nothing may follow |
//!
//! # Binding a context
//!
//! AWS KMS binds a context itself (its *encryption context*, checked on
//! decryption). Azure Key Vault's RSA-OAEP wrap has no label, so the
//! wrapped plaintext is `DEK (32 bytes) || SHA-256(F(domain) || F(context))`
//! and the 32-byte suffix is compared in constant time after unwrapping.

use legalis_crypto::CryptoError;
use legalis_crypto::aead::{AeadAlgorithm, Envelope, SymmetricKey, open, seal};
use legalis_crypto::secret::SecretBytes;
use legalis_crypto::sign::PublicKeyId;

/// Magic bytes of sealed data.
pub const SEALED_MAGIC: [u8; 4] = *b"LGKE";
/// Magic bytes of a wrapped data key.
pub const WRAPPED_DATA_KEY_MAGIC: [u8; 4] = *b"LGKD";
/// Format version of both.
pub const ENVELOPE_VERSION: u8 = 1;
/// The largest wrapped key accepted (AWS KMS ciphertext blobs are at most
/// 6144 bytes; RSA-4096 OAEP output is 512).
pub const MAX_WRAPPED_KEY_LEN: usize = 8192;

/// Domain of sealed-data associated data.
pub(crate) const SEAL_DOMAIN: &[u8] = b"legalis-net/kms/seal/v1";
/// Domain of a data key's context binding.
pub(crate) const DATA_KEY_DOMAIN: &[u8] = b"legalis-net/kms/data-key/v1";

const HEADER_LEN: usize = 11;

/// The service that wrapped a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WrapService {
    Aws = 1,
    Azure = 2,
}

impl WrapService {
    fn from_id(id: u8) -> Result<Self, CryptoError> {
        match id {
            1 => Ok(Self::Aws),
            2 => Ok(Self::Azure),
            other => Err(CryptoError::Malformed {
                what: "key-management envelope",
                reason: format!("unknown service id {other}").into(),
            }),
        }
    }
}

pub(crate) fn frame(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    out.extend_from_slice(bytes);
}

/// `SHA-256(F(domain) || F(context))`.
pub(crate) fn binding(domain: &[u8], context: &[u8]) -> Result<[u8; 32], CryptoError> {
    let mut input = Vec::with_capacity(domain.len() + context.len() + 16);
    frame(&mut input, domain);
    frame(&mut input, context);
    crate::digest::sha256(&input).map_err(|_| CryptoError::Internal {
        context: "SHA-256 of a key-management context",
    })
}

fn header(
    magic: [u8; 4],
    service: WrapService,
    aead: AeadAlgorithm,
    wrapped: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if wrapped.is_empty() || wrapped.len() > MAX_WRAPPED_KEY_LEN {
        return Err(CryptoError::Malformed {
            what: "key-management envelope",
            reason: format!(
                "a wrapped key of {} bytes (1 to {MAX_WRAPPED_KEY_LEN})",
                wrapped.len()
            )
            .into(),
        });
    }
    let len = u32::try_from(wrapped.len()).map_err(|_| CryptoError::Internal {
        context: "wrapped key length",
    })?;
    let mut out = Vec::with_capacity(HEADER_LEN + wrapped.len());
    out.extend_from_slice(&magic);
    out.push(ENVELOPE_VERSION);
    out.push(service as u8);
    out.push(aead.id());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(wrapped);
    Ok(out)
}

/// The parsed header: service, algorithm, wrapped key and where the rest
/// starts.
pub(crate) struct Parsed<'a> {
    pub(crate) service: WrapService,
    pub(crate) aead: AeadAlgorithm,
    pub(crate) wrapped: &'a [u8],
    pub(crate) header: &'a [u8],
    pub(crate) rest: &'a [u8],
}

fn parse(magic: [u8; 4], bytes: &[u8]) -> Result<Parsed<'_>, CryptoError> {
    let malformed = |reason: &'static str| CryptoError::Malformed {
        what: "key-management envelope",
        reason: reason.into(),
    };
    if bytes.len() < HEADER_LEN {
        return Err(malformed("truncated header"));
    }
    if bytes[..4] != magic {
        return Err(malformed("wrong magic bytes"));
    }
    if bytes[4] != ENVELOPE_VERSION {
        return Err(CryptoError::UnsupportedVersion {
            what: "key-management envelope",
            version: u32::from(bytes[4]),
        });
    }
    let service = WrapService::from_id(bytes[5])?;
    let aead = AeadAlgorithm::from_id(bytes[6])?;
    let len = u32::from_be_bytes([bytes[7], bytes[8], bytes[9], bytes[10]]) as usize;
    if len == 0 || len > MAX_WRAPPED_KEY_LEN {
        return Err(malformed("wrapped-key length out of range"));
    }
    let end = HEADER_LEN
        .checked_add(len)
        .filter(|end| *end <= bytes.len())
        .ok_or_else(|| malformed("truncated wrapped key"))?;
    Ok(Parsed {
        service,
        aead,
        wrapped: &bytes[HEADER_LEN..end],
        header: &bytes[..end],
        rest: &bytes[end..],
    })
}

fn seal_aad(header: &[u8], store_key: &PublicKeyId, associated_data: &[u8]) -> Vec<u8> {
    let mut aad = Vec::with_capacity(header.len() + associated_data.len() + 96);
    frame(&mut aad, SEAL_DOMAIN);
    frame(&mut aad, header);
    frame(&mut aad, store_key.as_bytes());
    frame(&mut aad, associated_data);
    aad
}

/// Builds sealed data from a wrapped key and its plaintext.
pub(crate) fn seal_with_dek(
    service: WrapService,
    store_key: &PublicKeyId,
    wrapped: &[u8],
    dek: &SymmetricKey,
    plaintext: &[u8],
    associated_data: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let mut out = header(SEALED_MAGIC, service, dek.algorithm(), wrapped)?;
    let aad = seal_aad(&out, store_key, associated_data);
    let envelope = seal(dek, &store_key.to_aead_key_id()?, plaintext, &aad)?;
    out.extend_from_slice(&envelope.to_bytes());
    Ok(out)
}

/// Parses sealed data (the caller unwraps `wrapped` and calls
/// [`open_with_dek`]).
pub(crate) fn parse_sealed(bytes: &[u8]) -> Result<Parsed<'_>, CryptoError> {
    let parsed = parse(SEALED_MAGIC, bytes)?;
    if parsed.rest.is_empty() {
        return Err(CryptoError::Malformed {
            what: "key-management envelope",
            reason: "no encrypted data".into(),
        });
    }
    Ok(parsed)
}

/// Decrypts sealed data with the unwrapped key.
pub(crate) fn open_with_dek(
    parsed: &Parsed<'_>,
    store_key: &PublicKeyId,
    dek: &SymmetricKey,
    associated_data: &[u8],
) -> Result<SecretBytes, CryptoError> {
    let envelope = Envelope::from_bytes(parsed.rest)?;
    if envelope.algorithm() != parsed.aead {
        return Err(CryptoError::VerificationFailed {
            what: "key-management envelope algorithm",
        });
    }
    let aad = seal_aad(parsed.header, store_key, associated_data);
    Ok(SecretBytes::from_vec(open(
        dek,
        &store_key.to_aead_key_id()?,
        &envelope,
        &aad,
    )?))
}

/// Encodes a wrapped data key.
pub(crate) fn encode_wrapped_data_key(
    service: WrapService,
    aead: AeadAlgorithm,
    wrapped: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    header(WRAPPED_DATA_KEY_MAGIC, service, aead, wrapped)
}

/// Parses a wrapped data key.
pub(crate) fn parse_wrapped_data_key(bytes: &[u8]) -> Result<Parsed<'_>, CryptoError> {
    let parsed = parse(WRAPPED_DATA_KEY_MAGIC, bytes)?;
    if !parsed.rest.is_empty() {
        return Err(CryptoError::Malformed {
            what: "wrapped data key",
            reason: "trailing bytes".into(),
        });
    }
    Ok(parsed)
}

#[cfg_attr(not(feature = "kms-azure"), allow(dead_code))]
/// Splits an unwrapped `DEK || binding` and checks the binding in constant
/// time.
pub(crate) fn split_bound_key(
    aead: AeadAlgorithm,
    unwrapped: &[u8],
    expected_binding: &[u8; 32],
) -> Result<SymmetricKey, CryptoError> {
    if unwrapped.len() != 64 {
        return Err(CryptoError::VerificationFailed {
            what: "unwrapped data key",
        });
    }
    let (key, bound) = unwrapped.split_at(32);
    let mut diff = 0_u8;
    for (a, b) in bound.iter().zip(expected_binding) {
        diff |= a ^ b;
    }
    if diff != 0 {
        return Err(CryptoError::VerificationFailed {
            what: "data-key context",
        });
    }
    SymmetricKey::from_slice(aead, key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_round_trip_and_tamper() -> Result<(), CryptoError> {
        let store = PublicKeyId::from_bytes([9; 32]);
        let dek = SymmetricKey::generate(AeadAlgorithm::default())?;
        let sealed = seal_with_dek(WrapService::Aws, &store, b"wrapped", &dek, b"m", b"ad")?;
        let parsed = parse_sealed(&sealed)?;
        assert_eq!(parsed.wrapped, b"wrapped");
        assert_eq!(open_with_dek(&parsed, &store, &dek, b"ad")?.expose(), b"m");
        assert!(open_with_dek(&parsed, &store, &dek, b"other").is_err());
        let other = PublicKeyId::from_bytes([8; 32]);
        assert!(open_with_dek(&parsed, &other, &dek, b"ad").is_err());
        // Changing the wrapped key changes the authenticated header.
        let mut changed = sealed.clone();
        changed[11] ^= 1;
        let parsed = parse_sealed(&changed)?;
        assert!(open_with_dek(&parsed, &store, &dek, b"ad").is_err());
        Ok(())
    }

    #[test]
    fn strict_parsing() {
        assert!(parse_sealed(b"LGKE").is_err());
        assert!(parse_sealed(b"LGKE\x02\x01\x01\0\0\0\x01x").is_err());
        assert!(parse_wrapped_data_key(b"LGKD\x01\x01\x01\0\0\0\x01xy").is_err());
        assert!(parse_wrapped_data_key(b"LGKD\x01\x03\x01\0\0\0\x01x").is_err());
        assert!(parse_wrapped_data_key(b"LGKD\x01\x01\x01\xff\xff\xff\xffx").is_err());
    }

    proptest::proptest! {
        #[test]
        fn envelope_parsers_never_panic(bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..256)) {
            let _ = parse_sealed(&bytes);
            let _ = parse_wrapped_data_key(&bytes);
            let mut sealed = b"LGKE".to_vec();
            sealed.extend_from_slice(&bytes);
            let _ = parse_sealed(&sealed);
            let mut wrapped = b"LGKD".to_vec();
            wrapped.extend_from_slice(&bytes);
            let _ = parse_wrapped_data_key(&wrapped);
        }

        #[test]
        fn sealed_envelopes_round_trip(
            wrapped in proptest::collection::vec(proptest::prelude::any::<u8>(), 1..600),
            message in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..300),
        ) {
            let store = PublicKeyId::from_bytes([3; 32]);
            let dek = SymmetricKey::generate(AeadAlgorithm::default())
                .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
            let sealed = seal_with_dek(WrapService::Azure, &store, &wrapped, &dek, &message, b"ad")
                .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
            let parsed = parse_sealed(&sealed)
                .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
            proptest::prop_assert_eq!(parsed.wrapped, &wrapped[..]);
            let opened = open_with_dek(&parsed, &store, &dek, b"ad")
                .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
            proptest::prop_assert_eq!(opened.expose(), &message[..]);
            // Any truncation is refused.
            for cut in [0, sealed.len() / 2, sealed.len() - 1] {
                proptest::prop_assert!(
                    parse_sealed(&sealed[..cut]).and_then(|p| open_with_dek(&p, &store, &dek, b"ad")).is_err()
                );
            }
        }
    }

    #[test]
    fn bound_key_checks_the_context() -> Result<(), CryptoError> {
        let b = binding(DATA_KEY_DOMAIN, b"ctx")?;
        let mut plain = vec![7_u8; 32];
        plain.extend_from_slice(&b);
        assert!(split_bound_key(AeadAlgorithm::default(), &plain, &b).is_ok());
        let other = binding(DATA_KEY_DOMAIN, b"other")?;
        assert!(split_bound_key(AeadAlgorithm::default(), &plain, &other).is_err());
        Ok(())
    }
}

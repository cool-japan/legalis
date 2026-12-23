//! PKCS #8 private keys (RFC 5958) for the in-memory signer: Ed25519
//! (RFC 8410), ECDSA (RFC 5915), RSA (RFC 8017) and ML-DSA (RFC 9881,
//! seed or seed-and-expanded form).
//!
//! This module only classifies the key (algorithm, curve, RSA modulus
//! size, ML-DSA form) so that the refusals keep their [`X509Error`] kinds;
//! it copies no key material. The key itself is decoded, checked and held
//! (zeroised on drop) by `legalis_crypto::external::ExternalPrivateKey`.

use legalis_crypto::CryptoError;
use legalis_crypto::external::{ExternalKeyPolicy, ExternalPrivateKey, MlDsaParameterSet};

use crate::asn1::{Reader, Rules, Tag};

use super::algorithm::AlgorithmPolicy;
use super::error::X509Error;
use super::oids;
use super::public_key::EcCurve;

/// Largest PKCS #8 input accepted (an ML-DSA-87 key in both forms is
/// under 5 KiB; RSA-8192 under 5 KiB). This is `legalis-crypto`'s bound on
/// classical DER.
pub(crate) const MAX_PKCS8_SIZE: usize = legalis_crypto::classical::MAX_CLASSICAL_DER_LEN;

/// What a PKCS #8 key is, read from its structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyShape {
    Ed25519,
    Ec(EcCurve),
    Rsa { bits: usize },
    MlDsa(MlDsaParameterSet),
}

fn malformed(reason: impl std::fmt::Display) -> X509Error {
    // Never include key bytes: only the structural reason.
    X509Error::malformed("PKCS #8 private key", reason.to_string())
}

/// Classify a DER `OneAsymmetricKey` / `PrivateKeyInfo` without copying
/// any key material.
pub(crate) fn classify(der: &[u8]) -> Result<KeyShape, X509Error> {
    if der.len() > MAX_PKCS8_SIZE {
        return Err(X509Error::TooLarge {
            what: "PKCS #8 private key",
            limit: MAX_PKCS8_SIZE,
        });
    }
    let mut outer = Reader::new(der, Rules::Der);
    let mut info = outer.sequence("PrivateKeyInfo").map_err(malformed)?;
    outer.finish("PrivateKeyInfo").map_err(malformed)?;
    let version = info.i64(Tag::INTEGER, "version").map_err(malformed)?;
    if version != 0 && version != 1 {
        return Err(malformed("unsupported version"));
    }
    let mut algorithm = info.sequence("privateKeyAlgorithm").map_err(malformed)?;
    let oid = algorithm.oid("algorithm").map_err(malformed)?;
    let parameters = if algorithm.is_empty() {
        None
    } else {
        Some(algorithm.read_tlv().map_err(malformed)?)
    };
    algorithm.finish("privateKeyAlgorithm").map_err(malformed)?;
    let key = info
        .octets(Tag::OCTET_STRING, "privateKey")
        .map_err(malformed)?;
    // attributes [0] and publicKey [1] (checked by legalis-crypto).
    while !info.is_empty() {
        let tlv = info.read_tlv().map_err(malformed)?;
        if !(tlv.tag == Tag::context(0, true) || tlv.tag == Tag::context(1, false)) {
            return Err(malformed("unexpected field"));
        }
    }

    let no_parameters = |what: &str| {
        if parameters.is_some() {
            Err(malformed(format!("{what} keys take no parameters")))
        } else {
            Ok(())
        }
    };
    match oid {
        o if o == oids::ED25519 => {
            no_parameters("Ed25519")?;
            Ok(KeyShape::Ed25519)
        }
        o if o == oids::EC_PUBLIC_KEY => {
            let curve_oid = match &parameters {
                Some(p) if p.tag == Tag::OID => p.content,
                _ => return Err(malformed("EC keys need a named curve")),
            };
            let curve = match curve_oid {
                c if c == oids::CURVE_P256 => EcCurve::P256,
                c if c == oids::CURVE_P384 => EcCurve::P384,
                c if c == oids::CURVE_P521 => EcCurve::P521,
                other => return Err(X509Error::unsupported_algorithm("elliptic curve", other)),
            };
            Ok(KeyShape::Ec(curve))
        }
        o if o == oids::RSA_ENCRYPTION => {
            match &parameters {
                Some(p) if p.tag == Tag::NULL && p.content.is_empty() => {}
                None => {}
                _ => return Err(malformed("rsaEncryption parameters must be NULL")),
            }
            Ok(KeyShape::Rsa {
                bits: rsa_private_modulus_bits(key)?,
            })
        }
        o if o == oids::ML_DSA_44 || o == oids::ML_DSA_65 || o == oids::ML_DSA_87 => {
            no_parameters("ML-DSA")?;
            let set = if o == oids::ML_DSA_44 {
                MlDsaParameterSet::MlDsa44
            } else if o == oids::ML_DSA_65 {
                MlDsaParameterSet::MlDsa65
            } else {
                MlDsaParameterSet::MlDsa87
            };
            // RFC 9881 section 6: CHOICE { seed [0] OCTET STRING (32),
            // expandedKey OCTET STRING, both SEQUENCE { seed, expandedKey } }.
            let mut r = Reader::new(key, Rules::Der);
            let choice = r.read_tlv().map_err(malformed)?;
            r.finish("ML-DSA-PrivateKey").map_err(malformed)?;
            if choice.tag == Tag::OCTET_STRING {
                return Err(X509Error::unsupported(
                    "ML-DSA private keys in the expandedKey-only form (use the seed form)",
                ));
            }
            if choice.tag != Tag::context(0, false) && choice.tag != Tag::SEQUENCE {
                return Err(malformed("invalid ML-DSA private key"));
            }
            Ok(KeyShape::MlDsa(set))
        }
        other => Err(X509Error::unsupported_algorithm("private key", other)),
    }
}

/// The modulus size of a PKCS #1 `RSAPrivateKey` (RFC 8017 A.1.2), read
/// without copying it.
fn rsa_private_modulus_bits(key: &[u8]) -> Result<usize, X509Error> {
    let mut outer = Reader::new(key, Rules::Der);
    let mut seq = outer.sequence("RSAPrivateKey").map_err(malformed)?;
    outer.finish("RSAPrivateKey").map_err(malformed)?;
    seq.i64(Tag::INTEGER, "version").map_err(malformed)?;
    let modulus = seq
        .integer_bytes(Tag::INTEGER, "modulus")
        .map_err(malformed)?;
    let magnitude =
        crate::asn1::unsigned_magnitude(modulus).ok_or_else(|| malformed("negative modulus"))?;
    let bits = match magnitude.first() {
        Some(&top) => magnitude
            .len()
            .checked_mul(8)
            .and_then(|b| b.checked_sub(top.leading_zeros() as usize))
            .ok_or_else(|| malformed("RSA modulus size out of range"))?,
        None => 0,
    };
    if bits == 0 || bits > super::algorithm::MAX_RSA_BITS {
        return Err(malformed("RSA modulus size out of range"));
    }
    Ok(bits)
}

/// The `X509Error` for a key `legalis-crypto` refused.
fn from_crypto(error: CryptoError) -> X509Error {
    match error {
        CryptoError::LimitExceeded { .. } => X509Error::TooLarge {
            what: "PKCS #8 private key",
            limit: MAX_PKCS8_SIZE,
        },
        CryptoError::Unsupported { what } => X509Error::unsupported(what.to_string()),
        other => malformed(other),
    }
}

/// Parse a DER PKCS #8 key: classified here, decoded and held by
/// `legalis-crypto`. RSA keys must satisfy `policy` (an
/// [`X509Error::AlgorithmRefused`] otherwise).
pub(crate) fn parse(
    der: &[u8],
    policy: &AlgorithmPolicy,
) -> Result<(KeyShape, ExternalPrivateKey), X509Error> {
    let shape = classify(der)?;
    if let KeyShape::Rsa { bits } = shape {
        policy.check_rsa_bits(bits)?;
    }
    // The policy minimum was applied above with its own error kind; the
    // legacy floor keeps legalis-crypto's structural RSA rules.
    let key = ExternalPrivateKey::from_pkcs8_der(der, &ExternalKeyPolicy::legacy())
        .map_err(from_crypto)?;
    Ok((shape, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 9881 seed form, written with this crate's DER writer: the
    /// reference for the encoding `legalis-crypto` produces.
    fn encode_ml_dsa_seed(oid: &[u8], seed: &[u8; 32]) -> Vec<u8> {
        use crate::asn1::Writer;
        let mut inner = Writer::new();
        inner.octets(Tag::context(0, false), seed);
        let inner = inner.into_bytes();
        let mut w = Writer::new();
        w.sequence(|w| {
            w.integer_i64(Tag::INTEGER, 0);
            w.sequence(|w| w.oid(oid));
            w.octets(Tag::OCTET_STRING, &inner);
        });
        w.into_bytes()
    }

    #[test]
    fn ml_dsa_seed_round_trip_is_byte_identical() -> Result<(), Box<dyn std::error::Error>> {
        for (oid, set) in [
            (oids::ML_DSA_44, MlDsaParameterSet::MlDsa44),
            (oids::ML_DSA_65, MlDsaParameterSet::MlDsa65),
            (oids::ML_DSA_87, MlDsaParameterSet::MlDsa87),
        ] {
            let der = encode_ml_dsa_seed(oid, &[7; 32]);
            let (shape, key) = parse(&der, &AlgorithmPolicy::default())?;
            assert_eq!(shape, KeyShape::MlDsa(set));
            assert_eq!(key.to_pkcs8_der()?.expose(), der.as_slice());
            assert_eq!(
                ExternalPrivateKey::ml_dsa_from_seed(set, &[7; 32])?
                    .to_pkcs8_der()?
                    .expose(),
                der.as_slice()
            );
        }
        Ok(())
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse(&[], &AlgorithmPolicy::default()).is_err());
        assert!(parse(&[0x30, 0x00], &AlgorithmPolicy::default()).is_err());
        assert!(matches!(
            parse(&vec![0x30; MAX_PKCS8_SIZE + 1], &AlgorithmPolicy::default()),
            Err(X509Error::TooLarge { .. })
        ));
    }

    #[test]
    fn expanded_only_ml_dsa_keys_are_unsupported() {
        use crate::asn1::Writer;
        let mut inner = Writer::new();
        inner.octets(Tag::OCTET_STRING, &[1; 64]);
        let inner = inner.into_bytes();
        let mut w = Writer::new();
        w.sequence(|w| {
            w.integer_i64(Tag::INTEGER, 0);
            w.sequence(|w| w.oid(oids::ML_DSA_65));
            w.octets(Tag::OCTET_STRING, &inner);
        });
        assert!(matches!(
            parse(&w.into_bytes(), &AlgorithmPolicy::default()),
            Err(X509Error::Unsupported { .. })
        ));
    }
}

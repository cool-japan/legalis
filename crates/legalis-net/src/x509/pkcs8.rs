//! PKCS #8 private keys (RFC 5958) for the in-memory signer: Ed25519
//! (RFC 8410), ECDSA (RFC 5915), RSA (RFC 8017) and ML-DSA (RFC 9881,
//! seed or seed-and-expanded form).

use std::fmt;

use zeroize::Zeroizing;

use crate::asn1::{Reader, Rules, Tag};

use super::error::X509Error;
use super::oids;
use super::public_key::EcCurve;

/// Largest PKCS #8 input accepted (an ML-DSA-87 key in both forms is
/// under 5 KiB; RSA-8192 under 5 KiB).
pub(crate) const MAX_PKCS8_SIZE: usize = 64 * 1024;

/// The ML-DSA parameter set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MlDsaLevel {
    L44,
    L65,
    L87,
}

/// A decoded private key. Secrets are zeroized on drop.
pub(crate) enum PrivateKey {
    Ed25519(Zeroizing<[u8; 32]>),
    Ec {
        curve: EcCurve,
        scalar: Zeroizing<Vec<u8>>,
    },
    Rsa(Box<rsa::PrivateKey>),
    MlDsa {
        level: MlDsaLevel,
        seed: Zeroizing<[u8; 32]>,
    },
}

impl fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Ed25519(_) => "PrivateKey(Ed25519, redacted)",
            Self::Ec { .. } => "PrivateKey(ECDSA, redacted)",
            Self::Rsa(_) => "PrivateKey(RSA, redacted)",
            Self::MlDsa { .. } => "PrivateKey(ML-DSA, redacted)",
        })
    }
}

fn malformed(reason: impl fmt::Display) -> X509Error {
    // Never include key bytes: only the structural reason.
    X509Error::malformed("PKCS #8 private key", reason.to_string())
}

fn seed32(bytes: &[u8]) -> Result<Zeroizing<[u8; 32]>, X509Error> {
    let array: [u8; 32] = bytes
        .try_into()
        .map_err(|_| malformed("the key is not 32 bytes"))?;
    Ok(Zeroizing::new(array))
}

/// Parse a DER `OneAsymmetricKey` / `PrivateKeyInfo`.
pub(crate) fn parse(der: &[u8]) -> Result<PrivateKey, X509Error> {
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
    // attributes [0] and publicKey [1] are ignored.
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
            let mut r = Reader::new(key, Rules::Der);
            let inner = r
                .octets(Tag::OCTET_STRING, "CurvePrivateKey")
                .map_err(malformed)?;
            r.finish("CurvePrivateKey").map_err(malformed)?;
            Ok(PrivateKey::Ed25519(seed32(inner)?))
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
            let mut r = Reader::new(key, Rules::Der);
            let mut ec = r.sequence("ECPrivateKey").map_err(malformed)?;
            r.finish("ECPrivateKey").map_err(malformed)?;
            if ec.i64(Tag::INTEGER, "version").map_err(malformed)? != 1 {
                return Err(malformed("ECPrivateKey version is not 1"));
            }
            let scalar = ec
                .octets(Tag::OCTET_STRING, "privateKey")
                .map_err(malformed)?;
            let expected = match curve {
                EcCurve::P256 => 32,
                EcCurve::P384 => 48,
                EcCurve::P521 => 66,
            };
            if scalar.len() != expected {
                return Err(malformed("EC private key of the wrong length"));
            }
            if let Some(params) = ec.optional(Tag::context(0, true)).map_err(malformed)? {
                let mut p = ec.enter(&params).map_err(malformed)?;
                if p.oid("namedCurve").map_err(malformed)? != curve_oid {
                    return Err(malformed("ECPrivateKey curve differs"));
                }
            }
            // publicKey [1] is not needed.
            Ok(PrivateKey::Ec {
                curve,
                scalar: Zeroizing::new(scalar.to_vec()),
            })
        }
        o if o == oids::RSA_ENCRYPTION => {
            match &parameters {
                Some(p) if p.tag == Tag::NULL && p.content.is_empty() => {}
                None => {}
                _ => return Err(malformed("rsaEncryption parameters must be NULL")),
            }
            use rsa::pkcs1::DecodeRsaPrivateKey as _;
            let key = rsa::PrivateKey::from_pkcs1_der(key)
                .map_err(|_| malformed("invalid RSAPrivateKey"))?;
            Ok(PrivateKey::Rsa(Box::new(key)))
        }
        o if o == oids::ML_DSA_44 || o == oids::ML_DSA_65 || o == oids::ML_DSA_87 => {
            no_parameters("ML-DSA")?;
            let level = if o == oids::ML_DSA_44 {
                MlDsaLevel::L44
            } else if o == oids::ML_DSA_65 {
                MlDsaLevel::L65
            } else {
                MlDsaLevel::L87
            };
            // RFC 9881 section 6: CHOICE { seed [0] OCTET STRING (32),
            // expandedKey OCTET STRING, both SEQUENCE { seed, expandedKey } }.
            let mut r = Reader::new(key, Rules::Der);
            let choice = r.read_tlv().map_err(malformed)?;
            r.finish("ML-DSA-PrivateKey").map_err(malformed)?;
            let seed = if choice.tag == Tag::context(0, false) {
                choice.content
            } else if choice.tag == Tag::SEQUENCE {
                let mut both = r.enter(&choice).map_err(malformed)?;
                let seed = both.octets(Tag::OCTET_STRING, "seed").map_err(malformed)?;
                both.octets(Tag::OCTET_STRING, "expandedKey")
                    .map_err(malformed)?;
                both.finish("both").map_err(malformed)?;
                seed
            } else if choice.tag == Tag::OCTET_STRING {
                return Err(X509Error::unsupported(
                    "ML-DSA private keys in the expandedKey-only form (use the seed form)",
                ));
            } else {
                return Err(malformed("invalid ML-DSA private key"));
            };
            Ok(PrivateKey::MlDsa {
                level,
                seed: seed32(seed)?,
            })
        }
        other => Err(X509Error::unsupported_algorithm("private key", other)),
    }
}

/// Encode an ML-DSA seed as PKCS #8 (seed form, RFC 9881).
#[cfg(any(test, feature = "test-util"))]
pub(crate) fn encode_ml_dsa_seed(level: MlDsaLevel, seed: &[u8; 32]) -> Zeroizing<Vec<u8>> {
    use crate::asn1::Writer;
    let oid = match level {
        MlDsaLevel::L44 => oids::ML_DSA_44,
        MlDsaLevel::L65 => oids::ML_DSA_65,
        MlDsaLevel::L87 => oids::ML_DSA_87,
    };
    let mut inner = Writer::new();
    inner.octets(Tag::context(0, false), seed);
    let inner = Zeroizing::new(inner.into_bytes());
    let mut w = Writer::new();
    w.sequence(|w| {
        w.integer_i64(Tag::INTEGER, 0);
        w.sequence(|w| w.oid(oid));
        w.octets(Tag::OCTET_STRING, &inner);
    });
    Zeroizing::new(w.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ml_dsa_seed_round_trip() -> Result<(), X509Error> {
        let der = encode_ml_dsa_seed(MlDsaLevel::L65, &[7; 32]);
        match parse(&der)? {
            PrivateKey::MlDsa { level, seed } => {
                assert_eq!(level, MlDsaLevel::L65);
                assert_eq!(*seed, [7; 32]);
            }
            other => panic!("unexpected {other:?}"),
        }
        Ok(())
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse(&[]).is_err());
        assert!(parse(&[0x30, 0x00]).is_err());
        assert!(parse(&vec![0x30; MAX_PKCS8_SIZE + 1]).is_err());
    }

    #[test]
    fn debug_is_redacted() {
        let key = PrivateKey::Ed25519(Zeroizing::new([0x41; 32]));
        assert!(!format!("{key:?}").contains("41"));
    }
}

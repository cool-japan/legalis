//! Verification of the CMS signature over the signed attributes, with the
//! signer certificate's public key (`oxicrypto-sig`).

use oxicrypto_core::Verifier as _;

use crate::asn1::{Oid, Reader, Rules};

use super::cert::Certificate;
use super::error::TsaError;
use super::hash::DigestAlgorithm;
use super::oids;

fn unsupported(what: &'static str, oid: &[u8]) -> TsaError {
    TsaError::UnsupportedAlgorithm {
        what,
        oid: Oid::from_content(oid).to_string(),
    }
}

/// The named curve of an EC public key.
fn curve<'a>(cert: &Certificate<'a>) -> Result<&'a [u8], TsaError> {
    let params = cert
        .key_parameters
        .ok_or_else(|| TsaError::malformed("EC public key without a named curve"))?;
    Reader::new(params, Rules::Der)
        .oid("namedCurve")
        .map_err(|_| TsaError::malformed("EC public key parameters are not a named curve"))
}

/// Verify `signature` over `message` (the DER signed attributes) with the
/// key of `signer`.
///
/// `signature_algorithm` / `parameters` come from the `SignerInfo`;
/// `digest` is its `digestAlgorithm`, which selects the hash where the
/// signature algorithm does not (bare `rsaEncryption` or
/// `id-ecPublicKey`).
pub(crate) fn verify(
    signer: &Certificate<'_>,
    signature_algorithm: &[u8],
    parameters: Option<&[u8]>,
    digest: DigestAlgorithm,
    message: &[u8],
    signature: &[u8],
) -> Result<(), TsaError> {
    let invalid = |_| TsaError::SignatureInvalid;
    let key = signer.key_algorithm;
    // RSA PKCS #1 v1.5.
    let rsa_hash = match signature_algorithm {
        a if a == oids::SHA256_WITH_RSA => Some(DigestAlgorithm::Sha256),
        a if a == oids::SHA384_WITH_RSA => Some(DigestAlgorithm::Sha384),
        a if a == oids::SHA512_WITH_RSA => Some(DigestAlgorithm::Sha512),
        a if a == oids::RSA_ENCRYPTION => Some(digest),
        _ => None,
    };
    if let Some(hash) = rsa_hash {
        if key != oids::RSA_ENCRYPTION {
            return Err(TsaError::SignatureInvalid);
        }
        // Parameters, when present, must be NULL.
        if let Some(p) = parameters
            && p != [0x05, 0x00]
        {
            return Err(TsaError::malformed("RSA signature parameters are not NULL"));
        }
        return match hash {
            DigestAlgorithm::Sha256 => {
                oxicrypto_sig::RsaPkcs1v15Sha256Verifier::from_spki_der(signer.spki)
                    .map_err(|_| TsaError::malformed("unusable RSA public key"))?
                    .verify(message, signature)
                    .map_err(invalid)
            }
            DigestAlgorithm::Sha384 => {
                oxicrypto_sig::RsaPkcs1v15Sha384Verifier::from_spki_der(signer.spki)
                    .map_err(|_| TsaError::malformed("unusable RSA public key"))?
                    .verify(message, signature)
                    .map_err(invalid)
            }
            DigestAlgorithm::Sha512 => {
                oxicrypto_sig::RsaPkcs1v15Sha512Verifier::from_spki_der(signer.spki)
                    .map_err(|_| TsaError::malformed("unusable RSA public key"))?
                    .verify(message, signature)
                    .map_err(invalid)
            }
            DigestAlgorithm::Sha1 => Err(unsupported("signature", oids::SHA1)),
        };
    }
    // ECDSA.
    let ecdsa_hash = match signature_algorithm {
        a if a == oids::ECDSA_SHA256 => Some(DigestAlgorithm::Sha256),
        a if a == oids::ECDSA_SHA384 => Some(DigestAlgorithm::Sha384),
        a if a == oids::ECDSA_SHA512 => Some(DigestAlgorithm::Sha512),
        a if a == oids::EC_PUBLIC_KEY => Some(digest),
        _ => None,
    };
    if let Some(hash) = ecdsa_hash {
        if key != oids::EC_PUBLIC_KEY {
            return Err(TsaError::SignatureInvalid);
        }
        if hash == DigestAlgorithm::Sha1 {
            return Err(unsupported("signature", oids::SHA1));
        }
        let prehash = hash
            .digest(message)
            .map_err(|_| TsaError::SignatureInvalid)?;
        let point = signer.public_key;
        let bad_key = |_| TsaError::malformed("unusable EC public key");
        return match curve(signer)? {
            c if c == oids::CURVE_P256 => oxicrypto_sig::EcdsaP256Verifier::from_sec1_bytes(point)
                .map_err(bad_key)?
                .verify_prehash(&prehash, signature)
                .map_err(invalid),
            c if c == oids::CURVE_P384 => oxicrypto_sig::EcdsaP384Verifier::from_sec1_bytes(point)
                .map_err(bad_key)?
                .verify_prehash(&prehash, signature)
                .map_err(invalid),
            c if c == oids::CURVE_P521 => oxicrypto_sig::EcdsaP521Verifier::from_sec1_bytes(point)
                .map_err(bad_key)?
                .verify_prehash(&prehash, signature)
                .map_err(invalid),
            other => Err(unsupported("elliptic curve", other)),
        };
    }
    // Ed25519 (RFC 8419): the signature covers the signed attributes
    // directly.
    if signature_algorithm == oids::ED25519 {
        if key != oids::ED25519 {
            return Err(TsaError::SignatureInvalid);
        }
        if parameters.is_some() {
            return Err(TsaError::malformed("Ed25519 with parameters"));
        }
        return oxicrypto_sig::Ed25519Verifier
            .verify(signer.public_key, message, signature)
            .map_err(invalid);
    }
    Err(unsupported("signature", signature_algorithm))
}

/// Read a signature `AlgorithmIdentifier`: OID and raw parameters.
pub(crate) fn read_algorithm<'a>(
    r: &mut Reader<'a>,
) -> Result<(&'a [u8], Option<&'a [u8]>), crate::asn1::Asn1Error> {
    let mut alg = r.sequence("signatureAlgorithm")?;
    let oid = alg.oid("signature algorithm")?;
    let parameters = if alg.is_empty() {
        None
    } else {
        Some(alg.read_tlv()?.raw)
    };
    alg.finish("signatureAlgorithm")?;
    Ok((oid, parameters))
}

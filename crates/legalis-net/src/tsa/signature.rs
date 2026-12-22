//! Verification of the CMS signature over the signed attributes, with the
//! signer certificate's public key, through the shared
//! [`crate::x509`] signature implementation: RSA PKCS #1 v1.5 and
//! RSASSA-PSS (SHA-256 / 384 / 512), ECDSA P-256 / P-384 / P-521, Ed25519,
//! and ML-DSA-44 / 65 / 87 (RFC 9882).

use crate::asn1::{Reader, Writer};
use crate::x509::{self, X509Error};

use super::cert::Certificate;
use super::error::TsaError;
use super::hash::DigestAlgorithm;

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
    let mut w = Writer::new();
    w.sequence(|w| {
        w.oid(signature_algorithm);
        if let Some(p) = parameters {
            w.raw(p);
        }
    });
    let algorithm_der = w.into_bytes();
    let map = |e: X509Error| match e {
        X509Error::SignatureInvalid | X509Error::KeyMismatch { .. } => TsaError::SignatureInvalid,
        X509Error::UnsupportedAlgorithm { what, oid } => {
            TsaError::UnsupportedAlgorithm { what, oid }
        }
        X509Error::AlgorithmRefused { reason } => TsaError::UnsupportedAlgorithm {
            what: "signature",
            oid: reason,
        },
        other => TsaError::malformed(other.to_string()),
    };
    let algorithm = x509::cms::signer_signature_algorithm(&algorithm_der, digest).map_err(map)?;
    signer
        .parsed
        .public_key()
        .verify(
            algorithm,
            message,
            signature,
            &x509::AlgorithmPolicy::default(),
        )
        .map_err(map)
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

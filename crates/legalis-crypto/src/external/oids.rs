//! Object identifiers (DER content octets) of the key algorithms of
//! [`super`], and the DER `SubjectPublicKeyInfo` writer for the keys whose
//! algorithm identifier has no parameters.

use super::scheme::MlDsaParameterSet;
use crate::error::{CryptoError, Result};

/// 1.3.101.112 (id-Ed25519, RFC 8410).
pub(crate) const ED25519: &[u8] = &[0x2b, 0x65, 0x70];
/// 1.3.101.113 (id-Ed448, RFC 8410).
pub(crate) const ED448: &[u8] = &[0x2b, 0x65, 0x71];
/// 2.16.840.1.101.3.4.3.17 (id-ml-dsa-44, RFC 9881).
pub(crate) const ML_DSA_44: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x11];
/// 2.16.840.1.101.3.4.3.18 (id-ml-dsa-65).
pub(crate) const ML_DSA_65: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x12];
/// 2.16.840.1.101.3.4.3.19 (id-ml-dsa-87).
pub(crate) const ML_DSA_87: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x13];

/// The OID of an ML-DSA parameter set.
pub(crate) const fn ml_dsa(set: MlDsaParameterSet) -> &'static [u8] {
    match set {
        MlDsaParameterSet::MlDsa44 => ML_DSA_44,
        MlDsaParameterSet::MlDsa65 => ML_DSA_65,
        MlDsaParameterSet::MlDsa87 => ML_DSA_87,
    }
}

/// The ML-DSA parameter set of an OID.
pub(crate) fn ml_dsa_of(oid: &[u8]) -> Option<MlDsaParameterSet> {
    match oid {
        ML_DSA_44 => Some(MlDsaParameterSet::MlDsa44),
        ML_DSA_65 => Some(MlDsaParameterSet::MlDsa65),
        ML_DSA_87 => Some(MlDsaParameterSet::MlDsa87),
        _ => None,
    }
}

/// Appends a DER TLV.
pub(crate) fn tlv(out: &mut Vec<u8>, tag: u8, content: &[u8]) -> Result<()> {
    out.push(tag);
    let len = content.len();
    if len < 0x80 {
        out.push(u8::try_from(len).map_err(|_| CryptoError::Internal {
            context: "DER length",
        })?);
    } else {
        let bytes = len.to_be_bytes();
        let skip = bytes.iter().take_while(|&&b| b == 0).count();
        let significant = bytes.get(skip..).unwrap_or(&[]);
        out.push(
            0x80 | u8::try_from(significant.len()).map_err(|_| CryptoError::Internal {
                context: "DER length",
            })?,
        );
        out.extend_from_slice(significant);
    }
    out.extend_from_slice(content);
    Ok(())
}

/// `SEQUENCE { SEQUENCE { oid }, BIT STRING (0 unused bits) key }`.
pub(crate) fn spki(oid: &[u8], key: &[u8]) -> Result<Vec<u8>> {
    let mut algorithm = Vec::with_capacity(oid.len() + 4);
    tlv(&mut algorithm, 0x06, oid)?;
    let mut inner = Vec::with_capacity(key.len() + oid.len() + 16);
    tlv(&mut inner, 0x30, &algorithm)?;
    let mut bits = Vec::with_capacity(key.len() + 1);
    bits.push(0);
    bits.extend_from_slice(key);
    tlv(&mut inner, 0x03, &bits)?;
    let mut out = Vec::with_capacity(inner.len() + 4);
    tlv(&mut out, 0x30, &inner)?;
    Ok(out)
}

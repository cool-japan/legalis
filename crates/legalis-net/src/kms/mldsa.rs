//! ML-DSA over a service that signs an externally computed μ (FIPS 204
//! section 6.2; AWS KMS `MessageType: EXTERNAL_MU`).
//!
//! `μ = SHAKE256(tr || 0x00 || len(ctx) || ctx || M, 64)` with
//! `tr = SHAKE256(pk, 64)` (FIPS 204 Algorithm 7, lines 6 and 7, pure
//! ML-DSA). With `ctx = ""` this is the signature a service makes over a
//! `RAW` message; with `ctx = "legalis-crypto/sign/v1"` and `M` the
//! legalis-crypto signing transcript it is a signature that
//! `legalis_crypto::sign::PublicKey::verify` accepts.

use legalis_crypto::CryptoError;
use legalis_crypto::sign::{
    PUBLIC_KEY_MAGIC, PublicKey, PublicKeyId, SIGN_FORMAT_VERSION, SIGNATURE_MAGIC, Signature,
    SignatureAlgorithm,
};
use ml_dsa::common::array::Array;
use ml_dsa::common::typenum::U64;
use ml_dsa::{EncodedSignature, EncodedVerifyingKey, MlDsa44, MlDsa65, MlDsa87, MlDsaParams};

/// The FIPS 204 context legalis-crypto signs with, and the first field of
/// its signing transcript.
pub(crate) const LEGALIS_SIGN_TAG: &[u8] = b"legalis-crypto/sign/v1";

/// An ML-DSA parameter set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MlDsaLevel {
    /// ML-DSA-44.
    MlDsa44,
    /// ML-DSA-65.
    MlDsa65,
    /// ML-DSA-87.
    MlDsa87,
}

impl MlDsaLevel {
    /// The public-key length in bytes.
    pub fn public_key_len(self) -> usize {
        match self {
            Self::MlDsa44 => 1312,
            Self::MlDsa65 => 1952,
            Self::MlDsa87 => 2592,
        }
    }

    /// The signature length in bytes.
    pub fn signature_len(self) -> usize {
        match self {
            Self::MlDsa44 => 2420,
            Self::MlDsa65 => 3309,
            Self::MlDsa87 => 4627,
        }
    }

    /// The legalis-crypto algorithm (ML-DSA-44 has none).
    pub(crate) fn signature_algorithm(self) -> Option<SignatureAlgorithm> {
        match self {
            Self::MlDsa44 => None,
            Self::MlDsa65 => Some(SignatureAlgorithm::MlDsa65),
            Self::MlDsa87 => Some(SignatureAlgorithm::MlDsa87),
        }
    }
}

fn frame(out: &mut Vec<u8>, bytes: &[u8]) {
    super::envelope::frame(out, bytes);
}

/// μ for `message` under `context` (at most 255 bytes).
pub(crate) fn mu(
    public_key: &[u8],
    context: &[u8],
    message: &[u8],
) -> Result<[u8; 64], CryptoError> {
    let ctx_len = u8::try_from(context.len()).map_err(|_| CryptoError::Malformed {
        what: "ML-DSA context",
        reason: "longer than 255 bytes".into(),
    })?;
    let mut tr = [0_u8; 64];
    oxicrypto_hash::shake256(public_key, &mut tr);
    let mut input = Vec::with_capacity(64 + 2 + context.len() + message.len());
    input.extend_from_slice(&tr);
    input.push(0);
    input.push(ctx_len);
    input.extend_from_slice(context);
    input.extend_from_slice(message);
    let mut out = [0_u8; 64];
    oxicrypto_hash::shake256(&input, &mut out);
    Ok(out)
}

/// Checks a legalis-crypto signing context: 1 to 255 bytes of printable
/// ASCII without spaces.
pub(crate) fn check_context(context: &str) -> Result<(), CryptoError> {
    if context.is_empty() || context.len() > 255 || !context.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(CryptoError::Malformed {
            what: "domain tag",
            reason: "must be 1..=255 bytes of printable ASCII without spaces".into(),
        });
    }
    Ok(())
}

/// The legalis-crypto signing transcript `F(tag) || F(algorithm name) ||
/// F(key id) || F(context) || F(message)`.
pub(crate) fn legalis_transcript(
    algorithm: SignatureAlgorithm,
    key_id: &PublicKeyId,
    context: &str,
    message: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    check_context(context)?;
    let mut out = Vec::with_capacity(message.len() + context.len() + 128);
    frame(&mut out, LEGALIS_SIGN_TAG);
    frame(&mut out, algorithm.name().as_bytes());
    frame(&mut out, key_id.as_bytes());
    frame(&mut out, context.as_bytes());
    frame(&mut out, message);
    Ok(out)
}

/// A legalis-crypto public key for a raw ML-DSA public key.
pub(crate) fn legalis_public_key(level: MlDsaLevel, raw: &[u8]) -> Result<PublicKey, CryptoError> {
    let algorithm = level
        .signature_algorithm()
        .ok_or_else(|| CryptoError::Unsupported {
            what: "ML-DSA-44 keys in legalis-crypto (only ML-DSA-65 and ML-DSA-87)".into(),
        })?;
    let mut encoded = Vec::with_capacity(6 + raw.len());
    encoded.extend_from_slice(&PUBLIC_KEY_MAGIC);
    encoded.push(SIGN_FORMAT_VERSION);
    encoded.push(algorithm.id());
    encoded.extend_from_slice(raw);
    PublicKey::from_bytes(&encoded)
}

/// A legalis-crypto signature from raw ML-DSA signature bytes.
pub(crate) fn legalis_signature(
    algorithm: SignatureAlgorithm,
    key_id: &PublicKeyId,
    material: &[u8],
) -> Result<Signature, CryptoError> {
    let mut encoded = Vec::with_capacity(38 + material.len());
    encoded.extend_from_slice(&SIGNATURE_MAGIC);
    encoded.push(SIGN_FORMAT_VERSION);
    encoded.push(algorithm.id());
    encoded.extend_from_slice(key_id.as_bytes());
    encoded.extend_from_slice(material);
    Signature::from_bytes(&encoded)
}

fn verify_mu_with<P: MlDsaParams>(public_key: &[u8], mu: &[u8; 64], signature: &[u8]) -> bool {
    let Ok(encoded) = EncodedVerifyingKey::<P>::try_from(public_key) else {
        return false;
    };
    let key = ml_dsa::VerifyingKey::<P>::decode(&encoded);
    let Ok(encoded) = EncodedSignature::<P>::try_from(signature) else {
        return false;
    };
    let Some(signature) = ml_dsa::Signature::<P>::decode(&encoded) else {
        return false;
    };
    let mu: Array<u8, U64> = Array::from(*mu);
    key.verify_mu(&mu, &signature)
}

/// Verifies an ML-DSA signature over μ.
pub(crate) fn verify_mu(
    level: MlDsaLevel,
    public_key: &[u8],
    mu: &[u8; 64],
    signature: &[u8],
) -> bool {
    match level {
        MlDsaLevel::MlDsa44 => verify_mu_with::<MlDsa44>(public_key, mu, signature),
        MlDsaLevel::MlDsa65 => verify_mu_with::<MlDsa65>(public_key, mu, signature),
        MlDsaLevel::MlDsa87 => verify_mu_with::<MlDsa87>(public_key, mu, signature),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_crypto::keystore::{
        KeyBackend, KeySpec, MemoryKeyStore, RawSignInput, RawSignatureScheme,
    };

    #[test]
    fn mu_matches_legalis_crypto_raw_and_framed_signatures() -> Result<(), CryptoError> {
        // legalis-crypto (through oxicrypto-pq) signs; our μ must make the
        // same signature verify, for the empty context and for the framed
        // transcript.
        let store = MemoryKeyStore::new();
        let info = store.generate(KeySpec::Signing(SignatureAlgorithm::MlDsa65))?;
        let public = info
            .public_key()
            .as_signing()
            .cloned()
            .ok_or(CryptoError::Internal { context: "kind" })?;
        let raw_pk = public.material().to_vec();
        let raw = store.sign_raw(
            &info.key_id(),
            RawSignatureScheme::MlDsa,
            RawSignInput::Message(b"message"),
        )?;
        let m = mu(&raw_pk, b"", b"message")?;
        assert!(verify_mu(MlDsaLevel::MlDsa65, &raw_pk, &m, &raw));
        let wrong = mu(&raw_pk, b"x", b"message")?;
        assert!(!verify_mu(MlDsaLevel::MlDsa65, &raw_pk, &wrong, &raw));

        let framed = store.sign(&info.key_id(), "legalis/test/v1", b"message")?;
        let tbs = legalis_transcript(
            public.algorithm(),
            &public.key_id(),
            "legalis/test/v1",
            b"message",
        )?;
        let m = mu(&raw_pk, LEGALIS_SIGN_TAG, &tbs)?;
        assert!(verify_mu(
            MlDsaLevel::MlDsa65,
            &raw_pk,
            &m,
            framed.material()
        ));

        // And the assembled key and signature encodings are the crate's.
        let rebuilt = legalis_public_key(MlDsaLevel::MlDsa65, &raw_pk)?;
        assert_eq!(rebuilt, public);
        let sig = legalis_signature(public.algorithm(), &public.key_id(), framed.material())?;
        rebuilt.verify("legalis/test/v1", b"message", &sig)?;
        Ok(())
    }
}

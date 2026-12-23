//! ML-DSA over a service that signs an externally computed μ (FIPS 204
//! section 6.2; AWS KMS `MessageType: EXTERNAL_MU`).
//!
//! `μ = SHAKE256(tr || 0x00 || len(ctx) || ctx || M, 64)` with
//! `tr = SHAKE256(pk, 64)` (FIPS 204 Algorithm 7, lines 6 and 7, pure
//! ML-DSA). Every μ is computed, and every signature over one verified, by
//! `legalis-crypto`: with the empty context
//! ([`legalis_crypto::external::ExternalPublicKey::ml_dsa_external_mu`]) it
//! is the signature a service makes over a `RAW` message; with
//! [`legalis_crypto::sign::PublicKey::framed_ml_dsa_mu`] it is a signature
//! that `legalis_crypto::sign::PublicKey::verify` accepts.

use legalis_crypto::CryptoError;
use legalis_crypto::external::{ExternalPublicKey, MlDsaMu, MlDsaParameterSet};
use legalis_crypto::sign::{PublicKey, PublicKeyId, Signature, SignatureAlgorithm};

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
        self.parameter_set().public_key_len()
    }

    /// The signature length in bytes.
    pub fn signature_len(self) -> usize {
        self.parameter_set().signature_len()
    }

    /// The `legalis-crypto` parameter set.
    pub(crate) fn parameter_set(self) -> MlDsaParameterSet {
        match self {
            Self::MlDsa44 => MlDsaParameterSet::MlDsa44,
            Self::MlDsa65 => MlDsaParameterSet::MlDsa65,
            Self::MlDsa87 => MlDsaParameterSet::MlDsa87,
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

/// μ of `message` under the empty context: the μ of the signature a
/// service makes over the `RAW` message (RFC 9881, pure ML-DSA).
pub(crate) fn raw_mu(
    level: MlDsaLevel,
    public_key: &[u8],
    message: &[u8],
) -> Result<[u8; 64], CryptoError> {
    let key = ExternalPublicKey::ml_dsa(level.parameter_set(), public_key)?;
    Ok(*key.ml_dsa_external_mu(b"", message)?.as_bytes())
}

/// μ of a legalis-crypto signature of `message` under `context` by
/// `public` (ML-DSA-65 or ML-DSA-87): what the service signs so that the
/// result is the material of a [`Signature`] `public` verifies.
pub(crate) fn framed_mu(
    public: &PublicKey,
    context: &str,
    message: &[u8],
) -> Result<[u8; 64], CryptoError> {
    Ok(*public.framed_ml_dsa_mu(context, message)?.as_bytes())
}

/// A legalis-crypto public key for a raw ML-DSA public key.
pub(crate) fn legalis_public_key(level: MlDsaLevel, raw: &[u8]) -> Result<PublicKey, CryptoError> {
    let algorithm = level
        .signature_algorithm()
        .ok_or_else(|| CryptoError::Unsupported {
            what: "ML-DSA-44 keys in legalis-crypto (only ML-DSA-65 and ML-DSA-87)".into(),
        })?;
    PublicKey::from_material_bytes(algorithm, raw)
}

/// A legalis-crypto signature from raw ML-DSA signature bytes.
pub(crate) fn legalis_signature(
    algorithm: SignatureAlgorithm,
    key_id: &PublicKeyId,
    material: &[u8],
) -> Result<Signature, CryptoError> {
    Signature::from_parts(algorithm, *key_id, material)
}

/// Verifies an ML-DSA signature over μ.
pub(crate) fn verify_mu(
    level: MlDsaLevel,
    public_key: &[u8],
    mu: &[u8; 64],
    signature: &[u8],
) -> bool {
    ExternalPublicKey::ml_dsa(level.parameter_set(), public_key)
        .and_then(|key| key.verify_ml_dsa_mu(&MlDsaMu::from_bytes(*mu), signature))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_crypto::keystore::{
        KeyBackend, KeySpec, MemoryKeyStore, RawSignInput, RawSignatureScheme,
    };

    #[test]
    fn mu_matches_legalis_crypto_raw_and_framed_signatures() -> Result<(), CryptoError> {
        // legalis-crypto signs; the μ computed here must make the same
        // signature verify, for the empty context and for the framed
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
        let m = raw_mu(MlDsaLevel::MlDsa65, &raw_pk, b"message")?;
        assert!(verify_mu(MlDsaLevel::MlDsa65, &raw_pk, &m, &raw));
        let wrong = raw_mu(MlDsaLevel::MlDsa65, &raw_pk, b"other message")?;
        assert!(!verify_mu(MlDsaLevel::MlDsa65, &raw_pk, &wrong, &raw));
        assert!(!verify_mu(MlDsaLevel::MlDsa87, &raw_pk, &m, &raw));

        let framed = store.sign(&info.key_id(), "legalis/test/v1", b"message")?;
        let m = framed_mu(&public, "legalis/test/v1", b"message")?;
        assert!(verify_mu(
            MlDsaLevel::MlDsa65,
            &raw_pk,
            &m,
            framed.material()
        ));
        let other = framed_mu(&public, "legalis/other/v1", b"message")?;
        assert!(!verify_mu(
            MlDsaLevel::MlDsa65,
            &raw_pk,
            &other,
            framed.material()
        ));

        // And the assembled key and signature encodings are the crate's.
        let rebuilt = legalis_public_key(MlDsaLevel::MlDsa65, &raw_pk)?;
        assert_eq!(rebuilt, public);
        let sig = legalis_signature(public.algorithm(), &public.key_id(), framed.material())?;
        rebuilt.verify("legalis/test/v1", b"message", &sig)?;
        Ok(())
    }

    #[test]
    fn ml_dsa_44_has_no_legalis_crypto_key() {
        assert!(matches!(
            legalis_public_key(MlDsaLevel::MlDsa44, &[0; 1312]),
            Err(CryptoError::Unsupported { .. })
        ));
    }
}

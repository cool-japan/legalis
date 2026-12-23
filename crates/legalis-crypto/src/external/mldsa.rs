//! Raw ML-DSA (FIPS 204) for [`super`]: all three parameter sets, a
//! caller-supplied context, and the externally computed message
//! representative μ (FIPS 204 section 6.2; the AWS KMS `EXTERNAL_MU`
//! message type).

use std::fmt;

use ml_dsa::common::array::Array;
use ml_dsa::{EncodedSignature, EncodedVerifyingKey, MlDsa44, MlDsa65, MlDsa87, MlDsaParams};
use oxicrypto_pq::mldsa::{
    SigningKey44, SigningKey65, SigningKey87, VerifyingKey44, VerifyingKey65, VerifyingKey87,
};
use rand_chacha::rand_core::CryptoRng;

use super::scheme::MlDsaParameterSet;
use crate::error::{CryptoError, Result};

/// Runs `f` on a thread with a large stack for ML-DSA-87 (its transient
/// buffers overflow the default stack of a test or worker thread), on the
/// calling thread otherwise.
fn on_stack<T: Send>(set: MlDsaParameterSet, f: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    match set {
        MlDsaParameterSet::MlDsa87 => {
            oxicrypto_pq::run_on_large_stack(f).map_err(|_| CryptoError::Internal {
                context: "ML-DSA-87 worker thread",
            })?
        }
        _ => f(),
    }
}

/// Checks the length of a public key and that it decodes.
pub(crate) fn check_public(set: MlDsaParameterSet, public: &[u8]) -> Result<()> {
    let ok = public.len() == set.public_key_len()
        && match set {
            MlDsaParameterSet::MlDsa44 => VerifyingKey44::from_bytes(public).is_ok(),
            MlDsaParameterSet::MlDsa65 => VerifyingKey65::from_bytes(public).is_ok(),
            MlDsaParameterSet::MlDsa87 => VerifyingKey87::from_bytes(public).is_ok(),
        };
    if ok {
        Ok(())
    } else {
        Err(CryptoError::malformed(
            "ML-DSA public key",
            format!("{set} public keys are {} bytes", set.public_key_len()),
        ))
    }
}

/// The public key of a 32-byte seed `ξ` (FIPS 204 Algorithm 6).
pub(crate) fn public_from_seed(set: MlDsaParameterSet, seed: &[u8; 32]) -> Result<Vec<u8>> {
    let err = |e| CryptoError::from_backend("ML-DSA seed", e);
    on_stack(set, || {
        Ok(match set {
            MlDsaParameterSet::MlDsa44 => SigningKey44::from_bytes(seed)
                .map_err(err)?
                .verifying_key()
                .to_bytes(),
            MlDsaParameterSet::MlDsa65 => SigningKey65::from_bytes(seed)
                .map_err(err)?
                .verifying_key()
                .to_bytes(),
            MlDsaParameterSet::MlDsa87 => SigningKey87::from_bytes(seed)
                .map_err(err)?
                .verifying_key()
                .to_bytes(),
        })
    })
}

/// `ML-DSA.Sign(sk, M, ctx)` (hedged with `rng`). The caller has checked
/// the context.
pub(crate) fn sign<R: CryptoRng + Send>(
    set: MlDsaParameterSet,
    seed: &[u8; 32],
    message: &[u8],
    context: &[u8],
    rng: &mut R,
) -> Result<Vec<u8>> {
    on_stack(set, || {
        let mut out = vec![0u8; set.signature_len()];
        let n = match set {
            MlDsaParameterSet::MlDsa44 => {
                oxicrypto_pq::mldsa44_sign_ctx(seed, message, context, &mut out, rng)
            }
            MlDsaParameterSet::MlDsa65 => {
                oxicrypto_pq::mldsa65_sign_ctx(seed, message, context, &mut out, rng)
            }
            MlDsaParameterSet::MlDsa87 => {
                oxicrypto_pq::mldsa87_sign_ctx(seed, message, context, &mut out, rng)
            }
        }
        .map_err(|e| CryptoError::from_backend("ML-DSA sign", e))?;
        out.truncate(n);
        Ok(out)
    })
}

/// `ML-DSA.Verify(pk, M, σ, ctx)`. The caller has checked the context.
pub(crate) fn verify(
    set: MlDsaParameterSet,
    public: &[u8],
    message: &[u8],
    context: &[u8],
    signature: &[u8],
) -> Result<()> {
    if signature.len() != set.signature_len() {
        return Err(CryptoError::verification("ML-DSA signature"));
    }
    let result = on_stack(set, || {
        Ok(match set {
            MlDsaParameterSet::MlDsa44 => {
                oxicrypto_pq::mldsa44_verify_ctx(public, message, context, signature)
            }
            MlDsaParameterSet::MlDsa65 => {
                oxicrypto_pq::mldsa65_verify_ctx(public, message, context, signature)
            }
            MlDsaParameterSet::MlDsa87 => {
                oxicrypto_pq::mldsa87_verify_ctx(public, message, context, signature)
            }
        })
    })?;
    result.map_err(|_| CryptoError::verification("ML-DSA signature"))
}

/// The 64-byte message representative μ of FIPS 204 (Algorithm 7, lines 6
/// and 7, pure ML-DSA):
///
/// `μ = SHAKE256(tr ‖ 0x00 ‖ len(ctx) ‖ ctx ‖ M, 64)` with
/// `tr = SHAKE256(pk, 64)`.
///
/// A service that signs μ (the AWS KMS `EXTERNAL_MU` message type) makes
/// the same signature as `ML-DSA.Sign(sk, M, ctx)`; μ is public (a hash of
/// public values).
///
/// Make one with [`super::ExternalPublicKey::ml_dsa_external_mu`] (any
/// context but the crate's reserved one) or
/// [`crate::sign::PublicKey::framed_ml_dsa_mu`] (this crate's framed
/// signatures).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct MlDsaMu([u8; 64]);

impl MlDsaMu {
    /// The 64 bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 64] {
        &self.0
    }

    /// μ from its 64 bytes (for example as a service received it).
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 64]) -> Self {
        Self(bytes)
    }
}

impl fmt::Debug for MlDsaMu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MlDsaMu({})", crate::encoding::hex_encode(&self.0))
    }
}

/// μ for `message` under `context` (unchecked: the callers check the
/// context's rule).
pub(crate) fn mu(public: &[u8], context: &[u8], message: &[u8]) -> Result<MlDsaMu> {
    let ctx_len = u8::try_from(context.len())
        .map_err(|_| CryptoError::malformed("ML-DSA context", "longer than 255 bytes"))?;
    let mut tr = [0u8; 64];
    oxicrypto_hash::shake256(public, &mut tr);
    let total = 64usize
        .checked_add(2)
        .and_then(|n| n.checked_add(context.len()))
        .and_then(|n| n.checked_add(message.len()))
        .ok_or_else(|| CryptoError::limit("ML-DSA message too long"))?;
    let mut input = Vec::with_capacity(total);
    input.extend_from_slice(&tr);
    input.push(0);
    input.push(ctx_len);
    input.extend_from_slice(context);
    input.extend_from_slice(message);
    let mut out = [0u8; 64];
    oxicrypto_hash::shake256(&input, &mut out);
    Ok(MlDsaMu(out))
}

fn verify_mu_with<P: MlDsaParams>(public: &[u8], mu: &MlDsaMu, signature: &[u8]) -> bool {
    let Ok(encoded) = EncodedVerifyingKey::<P>::try_from(public) else {
        return false;
    };
    let key = ml_dsa::VerifyingKey::<P>::decode(&encoded);
    let Ok(encoded) = EncodedSignature::<P>::try_from(signature) else {
        return false;
    };
    let Some(signature) = ml_dsa::Signature::<P>::decode(&encoded) else {
        return false;
    };
    key.verify_mu(&Array::from(mu.0), &signature)
}

/// Verifies an ML-DSA signature over μ.
pub(crate) fn verify_mu(
    set: MlDsaParameterSet,
    public: &[u8],
    mu: &MlDsaMu,
    signature: &[u8],
) -> Result<()> {
    let ok = on_stack(set, || {
        Ok(match set {
            MlDsaParameterSet::MlDsa44 => verify_mu_with::<MlDsa44>(public, mu, signature),
            MlDsaParameterSet::MlDsa65 => verify_mu_with::<MlDsa65>(public, mu, signature),
            MlDsaParameterSet::MlDsa87 => verify_mu_with::<MlDsa87>(public, mu, signature),
        })
    })?;
    if ok {
        Ok(())
    } else {
        Err(CryptoError::verification("ML-DSA signature over mu"))
    }
}

#[cfg(any(test, feature = "test-util"))]
fn sign_mu_with<P: MlDsaParams, R: CryptoRng + ?Sized>(
    seed: &[u8; 32],
    mu: &MlDsaMu,
    rng: &mut R,
) -> Result<Vec<u8>> {
    let seed: ml_dsa::Seed = Array::from(*seed);
    let key = ml_dsa::SigningKey::<P>::from_seed(&seed);
    let signature = key
        .expanded_key()
        .sign_mu_randomized(&Array::from(mu.0), rng)
        .map_err(|_| CryptoError::Internal {
            context: "ML-DSA signing over mu",
        })?;
    Ok(signature.encode().to_vec())
}

/// Signs μ with the key of `seed` (hedged). Only for mock services: any μ,
/// including one of this crate's framed signatures, is signed.
#[cfg(any(test, feature = "test-util"))]
pub(crate) fn sign_mu<R: CryptoRng + Send>(
    set: MlDsaParameterSet,
    seed: &[u8; 32],
    mu: &MlDsaMu,
    rng: &mut R,
) -> Result<Vec<u8>> {
    on_stack(set, || match set {
        MlDsaParameterSet::MlDsa44 => sign_mu_with::<MlDsa44, _>(seed, mu, rng),
        MlDsaParameterSet::MlDsa65 => sign_mu_with::<MlDsa65, _>(seed, mu, rng),
        MlDsaParameterSet::MlDsa87 => sign_mu_with::<MlDsa87, _>(seed, mu, rng),
    })
}

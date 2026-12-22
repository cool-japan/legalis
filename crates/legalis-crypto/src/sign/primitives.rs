//! Crate-private raw signature primitives, without this crate's framing.
//!
//! The public [`crate::sign`] API always signs a domain-separated transcript
//! (see [`super::tbs`]); these functions sign exactly the bytes given. They
//! are used by that API, by [`crate::jwt`] (JWS `EdDSA` signs the raw signing
//! input) and by the known-answer tests (RFC 8032, Wycheproof ML-DSA).

use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use oxicrypto_core::{Signer as _, Verifier as _};
use oxicrypto_pq::mldsa::{SigningKey65, SigningKey87, VerifyingKey65, VerifyingKey87};
use rand_chacha::rand_core::CryptoRng;
use zeroize::Zeroizing;

use super::algorithm::{ED25519_SIG_LEN, MlDsaLevel};
use crate::error::{CryptoError, Result};
use crate::hash::sha512;

/// The FIPS 204 context string this crate passes to ML-DSA. The caller's
/// domain-separation context is inside the signed transcript instead, where
/// it has no 255-byte limit and is shared with the Ed25519 component.
pub(crate) const MLDSA_CONTEXT: &[u8] = b"legalis-crypto/sign/v1";

/// Ed25519 public key of a 32-byte seed (RFC 8032 §5.1.5).
pub(crate) fn ed25519_public_from_seed(seed: &[u8; 32]) -> [u8; 32] {
    let h = Zeroizing::new(sha512(seed).into_bytes());
    let mut scalar = Zeroizing::new([0u8; 32]);
    scalar.copy_from_slice(&h[..32]);
    EdwardsPoint::mul_base_clamped(*scalar)
        .compress()
        .to_bytes()
}

/// Checks that 32 bytes are the canonical encoding of a curve point that is
/// not of small order. Non-canonical encodings (`y >= p`, or `x = 0` with
/// the sign bit set), which RFC 8032 section 5.1.3 says must fail to
/// decode, are refused: the decoded point must re-encode to the same bytes,
/// so one key never has two encodings (and two key ids or DIDs).
pub(crate) fn ed25519_check_public(public: &[u8; 32]) -> Result<()> {
    let point = CompressedEdwardsY(*public)
        .decompress()
        .ok_or_else(|| CryptoError::malformed("Ed25519 public key", "not a curve point"))?;
    if point.compress().to_bytes() != *public {
        return Err(CryptoError::malformed(
            "Ed25519 public key",
            "non-canonical point encoding",
        ));
    }
    if point.is_small_order() {
        return Err(CryptoError::malformed(
            "Ed25519 public key",
            "point of small order",
        ));
    }
    Ok(())
}

/// Ed25519 signature of `message` (RFC 8032, pure Ed25519).
pub(crate) fn ed25519_sign(seed: &[u8; 32], message: &[u8]) -> Result<[u8; ED25519_SIG_LEN]> {
    let mut out = [0u8; ED25519_SIG_LEN];
    let n = oxicrypto_sig::Ed25519
        .sign(seed, message, &mut out)
        .map_err(|e| CryptoError::from_backend("Ed25519 sign", e))?;
    if n != ED25519_SIG_LEN {
        return Err(CryptoError::Internal {
            context: "Ed25519 signature length",
        });
    }
    Ok(out)
}

/// Strict Ed25519 verification (rejects small-order keys and non-canonical
/// `S`, per RFC 8032 §5.1.7 and the `verify_strict` rules).
pub(crate) fn ed25519_verify(public: &[u8], message: &[u8], signature: &[u8]) -> Result<()> {
    oxicrypto_sig::Ed25519Verifier
        .verify(public, message, signature)
        .map_err(|e| match e {
            oxicrypto_core::CryptoError::InvalidKey => {
                CryptoError::malformed("Ed25519 public key", "rejected by the primitive")
            }
            _ => CryptoError::verification("Ed25519 signature"),
        })
}

/// Runs an ML-DSA operation: ML-DSA-65 on the calling thread, ML-DSA-87 on
/// a worker thread with a 2 MiB stack (its transient buffers overflow the
/// default stack of a test or worker thread).
fn on_stack_for<T: Send>(level: MlDsaLevel, f: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    match level {
        MlDsaLevel::L65 => f(),
        MlDsaLevel::L87 => {
            oxicrypto_pq::run_on_large_stack(f).map_err(|_| CryptoError::Internal {
                context: "ML-DSA-87 worker thread",
            })?
        }
    }
}

/// ML-DSA public key of a 32-byte seed `ξ` (FIPS 204 Algorithm 6).
pub(crate) fn mldsa_public_from_seed(level: MlDsaLevel, seed: &[u8; 32]) -> Result<Vec<u8>> {
    on_stack_for(level, || match level {
        MlDsaLevel::L65 => Ok(SigningKey65::from_bytes(seed)
            .map_err(|e| CryptoError::from_backend("ML-DSA-65 seed", e))?
            .verifying_key()
            .to_bytes()),
        MlDsaLevel::L87 => Ok(SigningKey87::from_bytes(seed)
            .map_err(|e| CryptoError::from_backend("ML-DSA-87 seed", e))?
            .verifying_key()
            .to_bytes()),
    })
}

/// Checks the length of an ML-DSA public key and that it decodes.
pub(crate) fn mldsa_check_public(level: MlDsaLevel, public: &[u8]) -> Result<()> {
    let ok = match level {
        MlDsaLevel::L65 => VerifyingKey65::from_bytes(public).is_ok(),
        MlDsaLevel::L87 => VerifyingKey87::from_bytes(public).is_ok(),
    };
    if ok {
        Ok(())
    } else {
        Err(CryptoError::malformed(
            "ML-DSA public key",
            format!(
                "{} public key must be {} bytes",
                level.name(),
                level.public_len()
            ),
        ))
    }
}

/// ML-DSA signature (FIPS 204 Algorithm 2, `ML-DSA.Sign`) with context
/// `ctx`. The 32-byte `rnd` is drawn from `rng`: hedged signing with a
/// CSPRNG, deterministic signing with an all-zero generator (tests only).
pub(crate) fn mldsa_sign<R: CryptoRng + Send>(
    level: MlDsaLevel,
    seed: &[u8; 32],
    message: &[u8],
    ctx: &[u8],
    rng: &mut R,
) -> Result<Vec<u8>> {
    on_stack_for(level, || {
        let mut out = vec![0u8; level.signature_len()];
        let n = match level {
            MlDsaLevel::L65 => oxicrypto_pq::mldsa65_sign_ctx(seed, message, ctx, &mut out, rng),
            MlDsaLevel::L87 => oxicrypto_pq::mldsa87_sign_ctx(seed, message, ctx, &mut out, rng),
        }
        .map_err(|e| CryptoError::from_backend("ML-DSA sign", e))?;
        out.truncate(n);
        Ok(out)
    })
}

/// ML-DSA verification (FIPS 204 Algorithm 3) with context `ctx`.
pub(crate) fn mldsa_verify(
    level: MlDsaLevel,
    public: &[u8],
    message: &[u8],
    ctx: &[u8],
    signature: &[u8],
) -> Result<()> {
    let result = on_stack_for(level, || {
        Ok(match level {
            MlDsaLevel::L65 => oxicrypto_pq::mldsa65_verify_ctx(public, message, ctx, signature),
            MlDsaLevel::L87 => oxicrypto_pq::mldsa87_verify_ctx(public, message, ctx, signature),
        })
    })?;
    result.map_err(|e| match e {
        oxicrypto_core::CryptoError::Encoding => {
            if signature.len() == level.signature_len() {
                CryptoError::malformed("ML-DSA public key", "wrong length")
            } else {
                CryptoError::verification("ML-DSA signature")
            }
        }
        oxicrypto_core::CryptoError::InvalidKey => {
            CryptoError::malformed("ML-DSA context", "longer than 255 bytes")
        }
        _ => CryptoError::verification("ML-DSA signature"),
    })
}

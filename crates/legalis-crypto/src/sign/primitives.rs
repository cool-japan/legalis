//! Crate-private raw signature primitives, without this crate's framing.
//!
//! The public [`crate::sign`] API always signs a domain-separated transcript
//! (see [`super::tbs`]); these functions sign exactly the bytes given. They
//! are used by that API, by [`crate::jwt`] (JWS `EdDSA` signs the raw signing
//! input) and by the known-answer tests (RFC 8032, Wycheproof ML-DSA).

use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use oxicrypto_core::{Signer as _, Verifier as _};
use oxicrypto_pq::mldsa::{SigningKey65, VerifyingKey65};
use rand_chacha::rand_core::CryptoRng;
use zeroize::Zeroizing;

use super::algorithm::{ED25519_SIG_LEN, MLDSA65_SIG_LEN};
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

/// Checks that 32 bytes decode to a curve point that is not of small order.
pub(crate) fn ed25519_check_public(public: &[u8; 32]) -> Result<()> {
    let point = CompressedEdwardsY(*public)
        .decompress()
        .ok_or_else(|| CryptoError::malformed("Ed25519 public key", "not a curve point"))?;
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

/// ML-DSA-65 key pair from the 32-byte seed `ξ` (FIPS 204 Algorithm 6).
fn mldsa65_signing_key(seed: &[u8; 32]) -> Result<SigningKey65> {
    SigningKey65::from_bytes(seed).map_err(|e| CryptoError::from_backend("ML-DSA-65 seed", e))
}

/// ML-DSA-65 public key of a seed.
pub(crate) fn mldsa65_public_from_seed(seed: &[u8; 32]) -> Result<Vec<u8>> {
    Ok(mldsa65_signing_key(seed)?.verifying_key().to_bytes())
}

/// Checks the length of an ML-DSA-65 public key and that it decodes.
pub(crate) fn mldsa65_check_public(public: &[u8]) -> Result<()> {
    VerifyingKey65::from_bytes(public)
        .map(|_| ())
        .map_err(|_| CryptoError::malformed("ML-DSA-65 public key", "wrong length"))
}

/// ML-DSA-65 signature (FIPS 204 Algorithm 2, `ML-DSA.Sign`) with context
/// `ctx`. The 32-byte `rnd` is drawn from `rng`: hedged signing with a
/// CSPRNG, deterministic signing with an all-zero generator (tests only).
pub(crate) fn mldsa65_sign<R: CryptoRng>(
    seed: &[u8; 32],
    message: &[u8],
    ctx: &[u8],
    rng: &mut R,
) -> Result<Vec<u8>> {
    let mut out = vec![0u8; MLDSA65_SIG_LEN];
    let n = oxicrypto_pq::mldsa65_sign_ctx(seed, message, ctx, &mut out, rng)
        .map_err(|e| CryptoError::from_backend("ML-DSA-65 sign", e))?;
    out.truncate(n);
    Ok(out)
}

/// ML-DSA-65 verification (FIPS 204 Algorithm 3) with context `ctx`.
pub(crate) fn mldsa65_verify(
    public: &[u8],
    message: &[u8],
    ctx: &[u8],
    signature: &[u8],
) -> Result<()> {
    oxicrypto_pq::mldsa65_verify_ctx(public, message, ctx, signature).map_err(|e| match e {
        oxicrypto_core::CryptoError::Encoding => {
            if signature.len() == MLDSA65_SIG_LEN {
                CryptoError::malformed("ML-DSA-65 public key", "wrong length")
            } else {
                CryptoError::verification("ML-DSA-65 signature")
            }
        }
        oxicrypto_core::CryptoError::InvalidKey => {
            CryptoError::malformed("ML-DSA-65 context", "longer than 255 bytes")
        }
        _ => CryptoError::verification("ML-DSA-65 signature"),
    })
}

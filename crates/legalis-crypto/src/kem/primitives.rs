//! Crate-private raw KEM primitives and the hybrid combiner.

use curve25519_dalek::montgomery::MontgomeryPoint;
use ml_kem::kem::KeyExport as _;
use oxicrypto_core::KeyAgreement as _;
use oxicrypto_pq::mlkem::{
    Ciphertext768, Ciphertext1024, DecapKey768, DecapKey1024, EncapKey768, EncapKey1024,
};
use rand_chacha::rand_core::CryptoRng;
use zeroize::Zeroizing;

use super::algorithm::{KemAlgorithm, MLKEM_SEED_LEN, MlKemLevel, X25519_LEN};
use crate::error::{CryptoError, Result};
use crate::hash::frame;
use crate::kdf::hkdf_sha256;

/// HKDF salt of the combiner.
pub(crate) const COMBINER_TAG: &[u8] = b"legalis-crypto/kem/combiner/v1";

/// X25519 public key of a 32-byte secret scalar (RFC 7748 §6.1; the scalar
/// is clamped).
pub(crate) fn x25519_public(scalar: &[u8; X25519_LEN]) -> [u8; X25519_LEN] {
    MontgomeryPoint::mul_base_clamped(*scalar).to_bytes()
}

/// X25519 shared secret. An all-zero result (a low-order peer point) is
/// rejected, as RFC 7748 §6.1 allows.
pub(crate) fn x25519_dh(
    scalar: &[u8; X25519_LEN],
    peer: &[u8],
) -> Result<Zeroizing<[u8; X25519_LEN]>> {
    let mut out = Zeroizing::new([0u8; X25519_LEN]);
    oxicrypto_kex::X25519
        .agree(scalar, peer, out.as_mut_slice())
        .map_err(|e| match e {
            oxicrypto_core::CryptoError::Kex => {
                CryptoError::malformed("X25519 public key", "low-order point")
            }
            other => CryptoError::from_backend("X25519", other),
        })?;
    Ok(out)
}

/// Rejects an X25519 public key of small order (and the non-canonical
/// encodings of such points), with the same error a later DH would give.
///
/// The clamped scalar below is a multiple of the cofactor 8 and smaller
/// than 2^255, which is less than 8·ℓ (curve) and 8·ℓ' (twist). Multiplying
/// a point by it therefore gives the identity (u = 0) exactly when the
/// point's order divides 8: the result is a complete low-order test, valid
/// for every 32-byte input, that does not depend on a blocklist.
pub(crate) fn x25519_check_public(public: &[u8]) -> Result<()> {
    let bytes: [u8; X25519_LEN] = public
        .try_into()
        .map_err(|_| CryptoError::malformed("X25519 public key", "must be 32 bytes"))?;
    let probe = MontgomeryPoint(bytes).mul_clamped([0x5a; X25519_LEN]);
    if bool::from(subtle::ConstantTimeEq::ct_eq(
        probe.as_bytes().as_slice(),
        [0u8; X25519_LEN].as_slice(),
    )) {
        return Err(CryptoError::malformed(
            "X25519 public key",
            "low-order point",
        ));
    }
    Ok(())
}

/// ML-KEM encapsulation key of a 64-byte seed `d || z` (FIPS 203
/// `ML-KEM.KeyGen_internal`).
pub(crate) fn mlkem_public_from_seed(level: MlKemLevel, seed: &[u8; MLKEM_SEED_LEN]) -> Vec<u8> {
    match level {
        MlKemLevel::L768 => {
            let dk = ml_kem::DecapsulationKey::<ml_kem::MlKem768>::from_seed((*seed).into());
            dk.encapsulation_key().to_bytes().to_vec()
        }
        MlKemLevel::L1024 => {
            let dk = ml_kem::DecapsulationKey::<ml_kem::MlKem1024>::from_seed((*seed).into());
            dk.encapsulation_key().to_bytes().to_vec()
        }
    }
}

/// Validates an ML-KEM encapsulation key (FIPS 203 §7.2 checks).
pub(crate) fn mlkem_check_public(level: MlKemLevel, public: &[u8]) -> Result<()> {
    let ok = match level {
        MlKemLevel::L768 => EncapKey768::from_bytes(public).is_ok(),
        MlKemLevel::L1024 => EncapKey1024::from_bytes(public).is_ok(),
    };
    if ok {
        Ok(())
    } else {
        Err(CryptoError::malformed(
            "ML-KEM public key",
            format!(
                "{} key: wrong length or fails the FIPS 203 modulus check",
                level.name()
            ),
        ))
    }
}

/// ML-KEM encapsulation: `(ciphertext, shared secret)`.
pub(crate) fn mlkem_encapsulate<R: CryptoRng>(
    level: MlKemLevel,
    public: &[u8],
    rng: &mut R,
) -> Result<(Vec<u8>, Zeroizing<[u8; 32]>)> {
    let mut out = Zeroizing::new([0u8; 32]);
    let ct = match level {
        MlKemLevel::L768 => {
            let ek = EncapKey768::from_bytes(public)
                .map_err(|e| CryptoError::from_backend("ML-KEM-768 public key", e))?;
            let (ct, ss) = ek
                .encapsulate(rng)
                .map_err(|e| CryptoError::from_backend("ML-KEM-768 encapsulate", e))?;
            out.copy_from_slice(ss.as_slice());
            ct.to_bytes()
        }
        MlKemLevel::L1024 => {
            let ek = EncapKey1024::from_bytes(public)
                .map_err(|e| CryptoError::from_backend("ML-KEM-1024 public key", e))?;
            let (ct, ss) = ek
                .encapsulate(rng)
                .map_err(|e| CryptoError::from_backend("ML-KEM-1024 encapsulate", e))?;
            out.copy_from_slice(ss.as_slice());
            ct.to_bytes()
        }
    };
    Ok((ct, out))
}

/// ML-KEM decapsulation (implicit rejection: a tampered ciphertext gives
/// an unrelated secret, never an error).
pub(crate) fn mlkem_decapsulate(
    level: MlKemLevel,
    seed: &[u8; MLKEM_SEED_LEN],
    ciphertext: &[u8],
) -> Result<Zeroizing<[u8; 32]>> {
    let mut out = Zeroizing::new([0u8; 32]);
    match level {
        MlKemLevel::L768 => {
            let dk = DecapKey768::from_bytes(seed)
                .map_err(|e| CryptoError::from_backend("ML-KEM-768 secret key", e))?;
            let ct = Ciphertext768::from_bytes(ciphertext)
                .map_err(|_| CryptoError::malformed("ML-KEM-768 ciphertext", "wrong length"))?;
            let ss = dk
                .decapsulate(&ct)
                .map_err(|e| CryptoError::from_backend("ML-KEM-768 decapsulate", e))?;
            out.copy_from_slice(ss.as_slice());
        }
        MlKemLevel::L1024 => {
            let dk = DecapKey1024::from_bytes(seed)
                .map_err(|e| CryptoError::from_backend("ML-KEM-1024 secret key", e))?;
            let ct = Ciphertext1024::from_bytes(ciphertext)
                .map_err(|_| CryptoError::malformed("ML-KEM-1024 ciphertext", "wrong length"))?;
            let ss = dk
                .decapsulate(&ct)
                .map_err(|e| CryptoError::from_backend("ML-KEM-1024 decapsulate", e))?;
            out.copy_from_slice(ss.as_slice());
        }
    }
    Ok(out)
}

/// The inputs of the combiner. Absent components are empty.
pub(crate) struct CombinerInput<'a> {
    pub(crate) algorithm: KemAlgorithm,
    pub(crate) ss_x25519: &'a [u8],
    pub(crate) ss_mlkem: &'a [u8],
    pub(crate) ct_x25519: &'a [u8],
    pub(crate) ct_mlkem: &'a [u8],
    pub(crate) pk_x25519: &'a [u8],
    pub(crate) pk_mlkem: &'a [u8],
}

/// The KEM combiner:
///
/// `HKDF-SHA256(salt = "legalis-crypto/kem/combiner/v1",
///              ikm  = F(ss_x25519) || F(ss_mlkem),
///              info = F(algorithm name) || F(ct_x25519) || F(ct_mlkem) ||
///                     F(pk_x25519) || F(pk_mlkem), L = 32)`
///
/// Both shared secrets, both ciphertexts and both recipient public keys are
/// bound, so substituting any one component changes the output.
pub(crate) fn combine(input: &CombinerInput<'_>) -> Result<Zeroizing<[u8; 32]>> {
    let mut ikm = Zeroizing::new(Vec::with_capacity(80));
    frame(&mut ikm, input.ss_x25519);
    frame(&mut ikm, input.ss_mlkem);
    let mut info = Vec::with_capacity(
        64 + input.ct_x25519.len()
            + input.ct_mlkem.len()
            + input.pk_x25519.len()
            + input.pk_mlkem.len(),
    );
    frame(&mut info, input.algorithm.name().as_bytes());
    frame(&mut info, input.ct_x25519);
    frame(&mut info, input.ct_mlkem);
    frame(&mut info, input.pk_x25519);
    frame(&mut info, input.pk_mlkem);
    let okm = hkdf_sha256(COMBINER_TAG, &ikm, &info, 32)?;
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(okm.expose());
    Ok(out)
}

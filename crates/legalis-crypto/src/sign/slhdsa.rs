//! Crate-private SLH-DSA (FIPS 205) primitives over the `slh-dsa` crate.
//!
//! The secret is the FIPS 205 private key `SK.seed || SK.prf || PK.seed ||
//! PK.root` (4n bytes). Parsing it recomputes `PK.root` from the seeds and
//! refuses a mismatch, so a stored secret cannot name a public key it does
//! not control. Signing uses the "pure" external interface (`slh_sign`,
//! FIPS 205 Algorithm 22) with a context string, hedged with an n-byte
//! `opt_rand` drawn by the caller.

use slh_dsa::{
    ParameterSet, Sha2_128f, Sha2_128s, Sha2_192f, Sha2_192s, Sha2_256f, Sha2_256s, Shake128f,
    Shake128s, Shake192f, Shake192s, Shake256f, Shake256s, Signature, SigningKey, VerifyingKey,
};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use super::algorithm::SlhDsaSet;
use crate::error::{CryptoError, Result};

/// Dispatches `$body` with `$p` bound to the parameter-set type of `$set`.
macro_rules! with_set {
    ($set:expr, $p:ident => $body:expr) => {
        match $set {
            SlhDsaSet::Sha2_128s => {
                type $p = Sha2_128s;
                $body
            }
            SlhDsaSet::Sha2_128f => {
                type $p = Sha2_128f;
                $body
            }
            SlhDsaSet::Sha2_192s => {
                type $p = Sha2_192s;
                $body
            }
            SlhDsaSet::Sha2_192f => {
                type $p = Sha2_192f;
                $body
            }
            SlhDsaSet::Sha2_256s => {
                type $p = Sha2_256s;
                $body
            }
            SlhDsaSet::Sha2_256f => {
                type $p = Sha2_256f;
                $body
            }
            SlhDsaSet::Shake128s => {
                type $p = Shake128s;
                $body
            }
            SlhDsaSet::Shake128f => {
                type $p = Shake128f;
                $body
            }
            SlhDsaSet::Shake192s => {
                type $p = Shake192s;
                $body
            }
            SlhDsaSet::Shake192f => {
                type $p = Shake192f;
                $body
            }
            SlhDsaSet::Shake256s => {
                type $p = Shake256s;
                $body
            }
            SlhDsaSet::Shake256f => {
                type $p = Shake256f;
                $body
            }
        }
    };
}

fn keygen_internal<P: ParameterSet>(
    sk_seed: &[u8],
    sk_prf: &[u8],
    pk_seed: &[u8],
) -> Zeroizing<Vec<u8>> {
    Zeroizing::new(SigningKey::<P>::slh_keygen_internal(sk_seed, sk_prf, pk_seed).to_vec())
}

/// FIPS 205 `slh_keygen_internal` (Algorithm 18): the 4n-byte private key
/// from three n-byte seeds.
pub(crate) fn slhdsa_keygen(
    set: SlhDsaSet,
    sk_seed: &[u8],
    sk_prf: &[u8],
    pk_seed: &[u8],
) -> Result<Zeroizing<Vec<u8>>> {
    let n = set.n();
    if sk_seed.len() != n || sk_prf.len() != n || pk_seed.len() != n {
        return Err(CryptoError::malformed(
            "SLH-DSA seed",
            format!("{} seeds must be {n} bytes each", set.name()),
        ));
    }
    Ok(with_set!(set, P => keygen_internal::<P>(sk_seed, sk_prf, pk_seed)))
}

/// Checks a 4n-byte private key: recomputes `PK.root` from the seeds and
/// compares it with the stored one. Returns the 2n-byte public key.
pub(crate) fn slhdsa_check_secret(set: SlhDsaSet, secret: &[u8]) -> Result<Vec<u8>> {
    let n = set.n();
    if secret.len() != 4 * n {
        return Err(CryptoError::malformed(
            "SLH-DSA private key",
            format!("{} private key must be {} bytes", set.name(), 4 * n),
        ));
    }
    let recomputed = slhdsa_keygen(set, &secret[..n], &secret[n..2 * n], &secret[2 * n..3 * n])?;
    if !bool::from(recomputed.ct_eq(secret)) {
        return Err(CryptoError::malformed(
            "SLH-DSA private key",
            "PK.root does not match the seeds",
        ));
    }
    Ok(secret[2 * n..].to_vec())
}

/// Checks the length of a 2n-byte public key (any 2n bytes are a key).
pub(crate) fn slhdsa_check_public(set: SlhDsaSet, public: &[u8]) -> Result<()> {
    if public.len() == 2 * set.n() {
        Ok(())
    } else {
        Err(CryptoError::malformed(
            "SLH-DSA public key",
            format!("{} public key must be {} bytes", set.name(), 2 * set.n()),
        ))
    }
}

fn sign_generic<P: ParameterSet>(
    secret: &[u8],
    message: &[u8],
    ctx: &[u8],
    opt_rand: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let key = SigningKey::<P>::try_from(secret)
        .map_err(|_| CryptoError::malformed("SLH-DSA private key", "wrong length"))?;
    let sig = key
        .try_sign_with_context(message, ctx, opt_rand)
        .map_err(|_| CryptoError::malformed("SLH-DSA context", "longer than 255 bytes"))?;
    Ok(sig.to_vec())
}

/// FIPS 205 `slh_sign` (Algorithm 22) with context `ctx`. `opt_rand` is the
/// n-byte hedging randomness; `None` is the deterministic variant (uses
/// `PK.seed`), for known-answer tests only.
pub(crate) fn slhdsa_sign(
    set: SlhDsaSet,
    secret: &[u8],
    message: &[u8],
    ctx: &[u8],
    opt_rand: Option<&[u8]>,
) -> Result<Vec<u8>> {
    if secret.len() != 4 * set.n() {
        return Err(CryptoError::malformed(
            "SLH-DSA private key",
            "wrong length",
        ));
    }
    if opt_rand.is_some_and(|r| r.len() != set.n()) {
        return Err(CryptoError::Internal {
            context: "SLH-DSA opt_rand length",
        });
    }
    with_set!(set, P => sign_generic::<P>(secret, message, ctx, opt_rand))
}

fn verify_generic<P: ParameterSet>(
    public: &[u8],
    message: &[u8],
    ctx: &[u8],
    signature: &[u8],
) -> Result<()> {
    let key = VerifyingKey::<P>::try_from(public)
        .map_err(|_| CryptoError::malformed("SLH-DSA public key", "wrong length"))?;
    let sig = Signature::<P>::try_from(signature)
        .map_err(|_| CryptoError::verification("SLH-DSA signature"))?;
    key.try_verify_with_context(message, ctx, &sig)
        .map_err(|_| CryptoError::verification("SLH-DSA signature"))
}

/// FIPS 205 `slh_verify` (Algorithm 24) with context `ctx`.
pub(crate) fn slhdsa_verify(
    set: SlhDsaSet,
    public: &[u8],
    message: &[u8],
    ctx: &[u8],
    signature: &[u8],
) -> Result<()> {
    if ctx.len() > 255 {
        return Err(CryptoError::malformed(
            "SLH-DSA context",
            "longer than 255 bytes",
        ));
    }
    with_set!(set, P => verify_generic::<P>(public, message, ctx, signature))
}

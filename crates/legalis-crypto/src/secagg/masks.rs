//! Key derivation and mask expansion.
//!
//! * The mask key of client `u` (a KEM key pair) is derived from a 32-byte
//!   secret *mask seed*: `HKDF-SHA256(salt = "legalis-crypto/secagg/mask-key/v1",
//!   ikm = seed, info = F(config digest) ‖ u16 u)`, which keys the stream
//!   from which the KEM key is generated.
//! * For a pair `u < v`, `u` encapsulates to `v`'s mask key with a
//!   randomness stream keyed by `HKDF(salt = ".../encapsulation/v1",
//!   ikm = seed_u, info = F(digest) ‖ u ‖ v)`. Both `u` (re-running the
//!   encapsulation) and `v` (decapsulating) obtain the KEM shared secret,
//!   and so can the server once it has reconstructed `seed_u` or `seed_v`
//!   of a client that dropped out.
//! * The pairwise mask key is `HKDF(salt = ".../pairwise-mask/v1",
//!   ikm = shared secret, info = F(digest) ‖ u ‖ v ‖ F(ciphertext))`; the
//!   self mask key is `HKDF(salt = ".../self-mask/v1", ikm = b_u,
//!   info = F(digest) ‖ u)`.
//! * A mask key expands to a vector with the ChaCha20 stream of
//!   `rand_chacha::ChaCha20Rng` (RFC 8439 block function, 64-bit counter
//!   from 0, stream 0), read as little-endian 64-bit words; each element
//!   is drawn by [`super::Modulus::sample`].

use rand_chacha::ChaCha20Rng;
use rand_chacha::rand_core::{Rng, SeedableRng};
use zeroize::Zeroizing;

use super::config::{ClientId, Modulus, SessionConfig};
use crate::error::{CryptoError, Result};
use crate::hash::frame;
use crate::kdf::hkdf_sha256;
use crate::kem::{
    Decapsulator as _, KemCiphertext, KemSharedSecret, RecipientPublicKey, RecipientSecretKey,
    encapsulate_with,
};
use crate::rand::SeededRandom;

const MASK_KEY_TAG: &[u8] = b"legalis-crypto/secagg/mask-key/v1";
const ENCAPSULATION_TAG: &[u8] = b"legalis-crypto/secagg/encapsulation/v1";
const PAIRWISE_TAG: &[u8] = b"legalis-crypto/secagg/pairwise-mask/v1";
const SELF_MASK_TAG: &[u8] = b"legalis-crypto/secagg/self-mask/v1";

/// Shamir context of the mask seeds.
pub(crate) const MASK_SEED_CONTEXT: &str = "legalis-crypto/secagg/mask-seed/v1";
/// Shamir context of the self-mask seeds.
pub(crate) const SELF_SEED_CONTEXT: &str = "legalis-crypto/secagg/self-seed/v1";

fn derive(salt: &[u8], ikm: &[u8], info: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let okm = hkdf_sha256(salt, ikm, info, 32)?;
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(okm.expose());
    Ok(out)
}

fn info(config: &SessionConfig, ids: &[ClientId], extra: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    frame(&mut out, config.digest());
    for id in ids {
        out.extend_from_slice(&id.get().to_be_bytes());
    }
    frame(&mut out, extra);
    out
}

/// The mask key pair of `owner` from its mask seed.
pub(crate) fn mask_key(
    config: &SessionConfig,
    owner: ClientId,
    seed: &[u8; 32],
) -> Result<RecipientSecretKey> {
    let key = derive(MASK_KEY_TAG, seed, &info(config, &[owner], b""))?;
    RecipientSecretKey::generate_with(config.kem(), &mut SeededRandom::new(&key))
}

/// The encapsulation by `low` to `high`'s mask key (deterministic in
/// `low`'s seed).
pub(crate) fn encapsulate_pair(
    config: &SessionConfig,
    low: ClientId,
    low_seed: &[u8; 32],
    high: ClientId,
    high_key: &RecipientPublicKey,
) -> Result<(KemCiphertext, KemSharedSecret)> {
    let key = derive(
        ENCAPSULATION_TAG,
        low_seed,
        &info(config, &[low, high], b""),
    )?;
    encapsulate_with(&mut SeededRandom::new(&key), high_key)
}

/// The shared secret of the pair, seen from `high` (decapsulation).
pub(crate) fn decapsulate_pair(
    high_key: &RecipientSecretKey,
    ciphertext: &KemCiphertext,
) -> Result<KemSharedSecret> {
    high_key.decapsulate(ciphertext)
}

/// The pairwise mask key of `low < high`.
pub(crate) fn pairwise_key(
    config: &SessionConfig,
    low: ClientId,
    high: ClientId,
    secret: &KemSharedSecret,
    ciphertext: &KemCiphertext,
) -> Result<Zeroizing<[u8; 32]>> {
    if low >= high {
        return Err(CryptoError::Internal {
            context: "pairwise key of an unordered pair",
        });
    }
    derive(
        PAIRWISE_TAG,
        secret.expose(),
        &info(config, &[low, high], ciphertext.as_bytes()),
    )
}

/// The self mask key of `owner`.
pub(crate) fn self_key(
    config: &SessionConfig,
    owner: ClientId,
    seed: &[u8; 32],
) -> Result<Zeroizing<[u8; 32]>> {
    derive(SELF_MASK_TAG, seed, &info(config, &[owner], b""))
}

/// Adds (`add = true`) or subtracts the mask expanded from `key` to
/// `values`, in place.
pub(crate) fn apply_mask(modulus: Modulus, key: &[u8; 32], values: &mut [u64], add: bool) {
    let mut stream = ChaCha20Rng::from_seed(*key);
    let mut next = || stream.next_u64();
    for v in values.iter_mut() {
        let m = modulus.sample(&mut next);
        *v = if add {
            modulus.add(*v, m)
        } else {
            modulus.sub(*v, m)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chacha20_stream_is_the_rfc_8439_block_function() {
        // RFC 8439 §2.3.2 uses a nonzero nonce; with key 0 and nonce 0 the
        // first block is the well-known ChaCha20 zero-key keystream
        // (draft-agl-tls-chacha20poly1305 test vector 1):
        // 76b8e0ada0f13d90405d6ae55386bd28...
        let mut s = ChaCha20Rng::from_seed([0u8; 32]);
        let w = s.next_u64();
        assert_eq!(
            w.to_le_bytes(),
            [0x76, 0xb8, 0xe0, 0xad, 0xa0, 0xf1, 0x3d, 0x90]
        );
    }

    #[test]
    fn mask_then_unmask_is_identity() {
        for m in [
            Modulus::power_of_two(64).unwrap(),
            Modulus::power_of_two(13).unwrap(),
            Modulus::prime(2_147_483_647).unwrap(),
        ] {
            let mut v = vec![0u64, 1, 2, 3, 4];
            let orig = v.clone();
            apply_mask(m, &[7; 32], &mut v, true);
            assert_ne!(v, orig);
            apply_mask(m, &[7; 32], &mut v, false);
            assert_eq!(v, orig);
        }
    }
}

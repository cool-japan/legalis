//! The ristretto255 group layer: generators, strict decoding, scalar helpers.
//!
//! Everything in [`crate::zk`] works in ristretto255 (RFC 9496), the
//! prime-order group built on Curve25519, through `curve25519-dalek`. The
//! group has no cofactor, so there are no small-subgroup cases to handle,
//! and its 32-byte encoding is canonical: every group element has exactly
//! one accepted byte string.
//!
//! # Generators
//!
//! No generator used here is chosen by hand. Each is the image, under the
//! RFC 9496 one-way map from 64 uniform bytes, of a SHA-512
//! [`crate::hash::Transcript`] under the domain
//! `legalis-crypto/zk/generators/v1` with the two fields `family` (an ASCII
//! name) and `index` (a `u64`):
//!
//! | Family | Index | Used as |
//! |---|---|---|
//! | `pedersen-value` | 0 | `G`, the base of the committed value |
//! | `pedersen-blinding` | 0 | `H`, the base of the blinding factor |
//! | `inner-product-q` | 0 | `Q`, the base of the inner product in the range proof |
//! | `bulletproof-g` | `i` | `G_i`, the vector generators of the range proof |
//! | `bulletproof-h` | `i` | `H_i`, the second vector of generators |
//!
//! Nobody knows a discrete-logarithm relation between any two of them
//! unless the discrete-logarithm problem in ristretto255 is easy or SHA-512
//! is not a random oracle; that is what makes the commitments binding.

use std::sync::{Mutex, OnceLock};

use curve25519_dalek::ristretto::{CompressedRistretto, RistrettoPoint};
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::{IsIdentity, MultiscalarMul};
use subtle::{Choice, ConditionallySelectable};
use zeroize::Zeroizing;

use crate::error::{CryptoError, Result};
use crate::hash::{HashAlgorithm, Transcript};
use crate::rand::SecureRandom;

/// Domain tag under which every generator is derived.
pub(crate) const GENERATORS_DOMAIN: &str = "legalis-crypto/zk/generators/v1";

/// Length of an encoded group element and of an encoded scalar.
pub(crate) const ELEMENT_LEN: usize = 32;

/// Largest number of vector generators of each family that is ever derived
/// (64 bits times 64 aggregated values).
pub(crate) const MAX_VECTOR_GENERATORS: usize = 4096;

/// A SHA-512 transcript digest as 64 bytes.
fn wide_digest(domain: &str, fields: &[(&str, &[u8])]) -> Result<Zeroizing<[u8; 64]>> {
    let mut t = Transcript::with_algorithm(HashAlgorithm::Sha512, domain)?;
    for (label, value) in fields {
        t.append(label, value);
    }
    let digest = t.finalize()?;
    let mut out = Zeroizing::new([0u8; 64]);
    if digest.as_bytes().len() != 64 {
        return Err(CryptoError::Internal {
            context: "SHA-512 transcript length",
        });
    }
    out.copy_from_slice(digest.as_bytes());
    Ok(out)
}

/// Hashes labelled fields to a group element (RFC 9496 §4.3.4 applied to a
/// SHA-512 transcript digest).
pub(crate) fn hash_to_point(domain: &str, fields: &[(&str, &[u8])]) -> Result<RistrettoPoint> {
    Ok(RistrettoPoint::from_uniform_bytes(&*wide_digest(
        domain, fields,
    )?))
}

/// Hashes labelled fields to a scalar: the 512-bit digest reduced modulo
/// the group order (bias below 2^-259).
pub(crate) fn hash_to_scalar(domain: &str, fields: &[(&str, &[u8])]) -> Result<Scalar> {
    Ok(Scalar::from_bytes_mod_order_wide(&*wide_digest(
        domain, fields,
    )?))
}

/// Derives the generator `family[index]`.
fn derive_generator(family: &str, index: u64) -> Result<RistrettoPoint> {
    let point = hash_to_point(
        GENERATORS_DOMAIN,
        &[
            ("family", family.as_bytes()),
            ("index", &index.to_be_bytes()),
        ],
    )?;
    // Probability 2^-252; a generator equal to the identity would make
    // commitments under it non-binding, so it is checked all the same.
    if point.is_identity() {
        return Err(CryptoError::Internal {
            context: "derived generator is the identity",
        });
    }
    Ok(point)
}

/// The fixed generators: the Pedersen pair and the inner-product base.
pub(crate) struct Generators {
    /// `G`: multiplies the committed value.
    pub(crate) g: RistrettoPoint,
    /// `H`: multiplies the blinding factor.
    pub(crate) h: RistrettoPoint,
    /// `Q`: multiplies the inner product in the range proof.
    pub(crate) q: RistrettoPoint,
    /// The encoding of `G`.
    pub(crate) g_bytes: CompressedRistretto,
    /// The encoding of `H`.
    pub(crate) h_bytes: CompressedRistretto,
}

static GENERATORS: OnceLock<Generators> = OnceLock::new();

/// The fixed generators, derived on first use.
pub(crate) fn generators() -> Result<&'static Generators> {
    if let Some(gens) = GENERATORS.get() {
        return Ok(gens);
    }
    let g = derive_generator("pedersen-value", 0)?;
    let h = derive_generator("pedersen-blinding", 0)?;
    let q = derive_generator("inner-product-q", 0)?;
    Ok(GENERATORS.get_or_init(|| Generators {
        g,
        h,
        q,
        g_bytes: g.compress(),
        h_bytes: h.compress(),
    }))
}

/// The vector generators derived so far (`G_i`, `H_i`), grown on demand.
static VECTOR_GENERATORS: Mutex<(Vec<RistrettoPoint>, Vec<RistrettoPoint>)> =
    Mutex::new((Vec::new(), Vec::new()));

/// The first `count` vector generators `(G_0..G_count, H_0..H_count)`.
pub(crate) fn vector_generators(
    count: usize,
) -> Result<(Vec<RistrettoPoint>, Vec<RistrettoPoint>)> {
    if count > MAX_VECTOR_GENERATORS {
        return Err(CryptoError::limit(format!(
            "a range proof over {count} bits exceeds the limit of {MAX_VECTOR_GENERATORS}"
        )));
    }
    // A poisoned lock only means another thread panicked while extending
    // the cache; the vectors hold complete entries either way.
    let mut cache = VECTOR_GENERATORS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    while cache.0.len() < count {
        let index = cache.0.len() as u64;
        let g = derive_generator("bulletproof-g", index)?;
        cache.0.push(g);
    }
    while cache.1.len() < count {
        let index = cache.1.len() as u64;
        let h = derive_generator("bulletproof-h", index)?;
        cache.1.push(h);
    }
    Ok((cache.0[..count].to_vec(), cache.1[..count].to_vec()))
}

/// A uniformly random scalar: 64 bytes from `rng` reduced modulo the group
/// order.
pub(crate) fn random_scalar(rng: &mut dyn SecureRandom) -> Result<Scalar> {
    let mut wide = Zeroizing::new([0u8; 64]);
    rng.fill_bytes(wide.as_mut_slice())?;
    Ok(Scalar::from_bytes_mod_order_wide(&wide))
}

/// Parses a canonical scalar (an integer below the group order, 32 bytes
/// little-endian). Anything else is [`CryptoError::Malformed`].
pub(crate) fn scalar_from_bytes(what: &'static str, bytes: &[u8]) -> Result<Scalar> {
    let array: [u8; ELEMENT_LEN] = bytes
        .try_into()
        .map_err(|_| CryptoError::malformed(what, "a scalar is 32 bytes"))?;
    Option::<Scalar>::from(Scalar::from_canonical_bytes(array))
        .ok_or_else(|| CryptoError::malformed(what, "non-canonical scalar"))
}

/// A group element together with its encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Element {
    /// The decoded element.
    pub(crate) point: RistrettoPoint,
    /// Its canonical 32-byte encoding.
    pub(crate) bytes: CompressedRistretto,
}

impl Element {
    /// Encodes a group element.
    pub(crate) fn new(point: RistrettoPoint) -> Self {
        Self {
            point,
            bytes: point.compress(),
        }
    }

    /// Parses the canonical encoding of a group element. A string that is
    /// not the RFC 9496 encoding of an element is
    /// [`CryptoError::Malformed`].
    pub(crate) fn from_bytes(what: &'static str, bytes: &[u8]) -> Result<Self> {
        let compressed = CompressedRistretto::from_slice(bytes)
            .map_err(|_| CryptoError::malformed(what, "a group element is 32 bytes"))?;
        let point = compressed
            .decompress()
            .ok_or_else(|| CryptoError::malformed(what, "not a ristretto255 group element"))?;
        Ok(Self {
            point,
            bytes: compressed,
        })
    }

    /// The 32 encoded bytes.
    pub(crate) fn as_bytes(&self) -> &[u8; ELEMENT_LEN] {
        self.bytes.as_bytes()
    }
}

/// `value * G + blinding * H`, in constant time.
pub(crate) fn pedersen_commit(value: &Scalar, blinding: &Scalar) -> Result<RistrettoPoint> {
    let gens = generators()?;
    Ok(RistrettoPoint::multiscalar_mul(
        [value, blinding],
        [&gens.g, &gens.h],
    ))
}

/// The scalar of a signed 64-bit integer (`-n` is the group order minus
/// `n`), without branching on the sign.
pub(crate) fn scalar_from_i64(value: i64) -> Scalar {
    let magnitude = Scalar::from(value.unsigned_abs());
    let negated = -magnitude;
    let is_negative = Choice::from(u8::from(value < 0));
    Scalar::conditional_select(&magnitude, &negated, is_negative)
}

/// The scalar of a public integer of up to 127 bits and a sign.
pub(crate) fn scalar_from_i128(value: i128) -> Scalar {
    let magnitude = Scalar::from(value.unsigned_abs());
    if value < 0 { -magnitude } else { magnitude }
}

#[cfg(test)]
mod tests {
    use curve25519_dalek::traits::Identity;

    use super::*;
    use crate::encoding::{hex_decode, hex_encode};
    use crate::rand::DeterministicRng;

    /// Vectors computed by `tests/data/zk_ristretto255.py`, an independent
    /// implementation of RFC 9496 and of the derivations of this module.
    const VECTORS: &str = include_str!("../../tests/data/zk_ristretto255.txt");

    fn vector_lines(kind: &str) -> Vec<Vec<&'static str>> {
        VECTORS
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| l.split(' ').collect::<Vec<_>>())
            .filter(|f| f[0] == kind)
            .collect()
    }

    #[test]
    fn rfc9496_multiples_of_the_base_point() {
        // RFC 9496 Appendix A.1, recomputed by the reference script: the
        // encodings of 0*B .. 16*B for the standard base point B.
        let lines = vector_lines("multiple");
        assert_eq!(lines.len(), 17);
        let base = curve25519_dalek::constants::RISTRETTO_BASEPOINT_POINT;
        let mut acc = RistrettoPoint::identity();
        for (k, f) in lines.iter().enumerate() {
            assert_eq!(f[1].parse::<usize>().unwrap(), k);
            assert_eq!(hex_encode(acc.compress().as_bytes()), f[2], "{k} * B");
            let parsed = Element::from_bytes("test", &hex_decode(f[2]).unwrap()).unwrap();
            assert_eq!(parsed.point, acc);
            acc += base;
        }
        // The anchor that ties the script to the RFC: the base point.
        assert_eq!(
            lines[1][2],
            "e2f2ae0a6abc4e71a884a961c500515f58e30b6aa582dd8db6a65945e08d2d76"
        );
    }

    #[test]
    fn rfc9496_one_way_map() {
        // RFC 9496 Appendix A.3: 64 uniform bytes to a group element. This
        // is the map every generator of this module goes through.
        let lines = vector_lines("oneway");
        assert_eq!(lines.len(), 5);
        for f in lines {
            let wide: [u8; 64] = hex_decode(f[1]).unwrap().try_into().unwrap();
            let point = RistrettoPoint::from_uniform_bytes(&wide);
            assert_eq!(hex_encode(point.compress().as_bytes()), f[2]);
        }
    }

    #[test]
    fn decoding_agrees_with_the_reference_decoder() {
        // Random and crafted 32-byte strings, classified by the reference
        // decoder: this decoder must accept exactly the same ones and
        // re-encode them to the same bytes.
        let lines = vector_lines("decode");
        assert!(lines.len() >= 300);
        let (mut good, mut bad) = (0, 0);
        for f in lines {
            let bytes = hex_decode(f[1]).unwrap();
            let parsed = Element::from_bytes("test", &bytes);
            match f[2] {
                "ok" => {
                    let element = parsed.unwrap();
                    assert_eq!(element.point.compress().as_bytes()[..], bytes[..]);
                    good += 1;
                }
                "bad" => {
                    assert!(parsed.unwrap_err().is_malformed(), "{}", f[1]);
                    bad += 1;
                }
                other => panic!("unknown verdict {other}"),
            }
        }
        assert!(good >= 50 && bad >= 50, "{good} accepted, {bad} rejected");
        assert!(Element::from_bytes("test", &[0u8; 31]).is_err());
        assert!(Element::from_bytes("test", &[0u8; 33]).is_err());
    }

    #[test]
    fn generators_match_the_reference_derivation() {
        let gens = generators().unwrap();
        let (g_vec, h_vec) = vector_generators(4).unwrap();
        let mut seen = 0;
        for f in vector_lines("generator") {
            let index: usize = f[2].parse().unwrap();
            let point = match f[1] {
                "pedersen-value" => gens.g,
                "pedersen-blinding" => gens.h,
                "inner-product-q" => gens.q,
                "bulletproof-g" => g_vec[index],
                "bulletproof-h" => h_vec[index],
                other => panic!("unknown family {other}"),
            };
            assert_eq!(hex_encode(point.compress().as_bytes()), f[3], "{}", f[1]);
            seen += 1;
        }
        assert_eq!(seen, 11);
        assert_eq!(gens.g_bytes, gens.g.compress());
        assert_eq!(gens.h_bytes, gens.h.compress());
    }

    #[test]
    fn generators_are_distinct_and_never_the_identity() {
        let gens = generators().unwrap();
        let (g_vec, h_vec) = vector_generators(128).unwrap();
        let mut all: Vec<[u8; 32]> = vec![
            gens.g.compress().to_bytes(),
            gens.h.compress().to_bytes(),
            gens.q.compress().to_bytes(),
            curve25519_dalek::constants::RISTRETTO_BASEPOINT_COMPRESSED.to_bytes(),
        ];
        all.extend(g_vec.iter().map(|p| p.compress().to_bytes()));
        all.extend(h_vec.iter().map(|p| p.compress().to_bytes()));
        assert!(all.iter().all(|b| *b != [0u8; 32]));
        let total = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), total);
        // A prefix of a longer request equals a shorter request.
        let (g_short, h_short) = vector_generators(8).unwrap();
        assert_eq!(g_short[..], g_vec[..8]);
        assert_eq!(h_short[..], h_vec[..8]);
        assert!(
            vector_generators(MAX_VECTOR_GENERATORS + 1)
                .unwrap_err()
                .is_limit_exceeded()
        );
    }

    #[test]
    fn pedersen_commitments_match_the_reference() {
        let mut seen = 0;
        for f in vector_lines("commit") {
            let value = scalar_from_bytes("test", &hex_decode(f[1]).unwrap()).unwrap();
            let blinding = scalar_from_bytes("test", &hex_decode(f[2]).unwrap()).unwrap();
            let point = pedersen_commit(&value, &blinding).unwrap();
            assert_eq!(hex_encode(point.compress().as_bytes()), f[3]);
            seen += 1;
        }
        assert_eq!(seen, 5);
    }

    #[test]
    fn scalars_parse_only_in_canonical_form() {
        // The group order l, little-endian: l itself and l + 1 are not
        // canonical; l - 1 is.
        let order =
            hex_decode("edd3f55c1a631258d69cf7a2def9de1400000000000000000000000000000010").unwrap();
        assert!(
            scalar_from_bytes("test", &order)
                .unwrap_err()
                .is_malformed()
        );
        let mut below = order.clone();
        below[0] -= 1;
        assert_eq!(scalar_from_bytes("test", &below).unwrap(), -Scalar::ONE);
        let mut above = order;
        above[0] += 1;
        assert!(scalar_from_bytes("test", &above).is_err());
        assert!(scalar_from_bytes("test", &[0xff; 32]).is_err());
        assert!(scalar_from_bytes("test", &[0u8; 31]).is_err());
        assert_eq!(scalar_from_bytes("test", &[0u8; 32]).unwrap(), Scalar::ZERO);
    }

    #[test]
    fn signed_integers_map_to_field_negatives() {
        assert_eq!(scalar_from_i64(0), Scalar::ZERO);
        assert_eq!(scalar_from_i64(7), Scalar::from(7u64));
        assert_eq!(scalar_from_i64(-7), -Scalar::from(7u64));
        assert_eq!(scalar_from_i64(i64::MIN), -Scalar::from(1u64 << 63));
        assert_eq!(scalar_from_i64(i64::MAX), Scalar::from(i64::MAX as u64));
        assert_eq!(scalar_from_i128(-7), scalar_from_i64(-7));
        assert_eq!(
            scalar_from_i128(i128::from(u64::MAX) + 1),
            Scalar::from(u64::MAX) + Scalar::ONE
        );
        // x + (-x) = 0 in the field.
        assert_eq!(scalar_from_i64(-123) + scalar_from_i64(123), Scalar::ZERO);
    }

    #[test]
    fn random_scalars_are_reproducible_under_a_seed_and_distinct() {
        let mut a = DeterministicRng::from_seed([1; 32]);
        let mut b = DeterministicRng::from_seed([1; 32]);
        let x = random_scalar(&mut a).unwrap();
        assert_eq!(x, random_scalar(&mut b).unwrap());
        assert_ne!(x, random_scalar(&mut a).unwrap());
    }

    #[test]
    fn hashing_separates_domains_and_fields() {
        let p = hash_to_point("legalis/test/a/v1", &[("x", b"1")]).unwrap();
        assert_ne!(
            p,
            hash_to_point("legalis/test/b/v1", &[("x", b"1")]).unwrap()
        );
        assert_ne!(
            p,
            hash_to_point("legalis/test/a/v1", &[("y", b"1")]).unwrap()
        );
        assert_eq!(
            p,
            hash_to_point("legalis/test/a/v1", &[("x", b"1")]).unwrap()
        );
        let s = hash_to_scalar("legalis/test/a/v1", &[("x", b"1")]).unwrap();
        assert_ne!(
            s,
            hash_to_scalar("legalis/test/a/v1", &[("x", b"2")]).unwrap()
        );
        assert!(hash_to_point("", &[]).is_err());
    }
}

//! Pedersen commitments and their openings.

use std::fmt;
use std::str::FromStr;

use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::IsIdentity;
use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use zeroize::Zeroize;

use super::group::{ELEMENT_LEN, Element, pedersen_commit, random_scalar, scalar_from_bytes};
use super::value::{AttributeKind, AttributeValue};
use crate::codec::Reader;
use crate::encoding::{hex_decode_array, hex_encode, is_lower_hex};
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::secret::SecretBytes;

/// Magic bytes of an encoded [`Opening`]: `"LGZO"`.
pub const OPENING_MAGIC: [u8; 4] = *b"LGZO";
/// Format version of the encodings of this module.
pub const ZK_FORMAT_VERSION: u8 = 1;

/// A Pedersen commitment `C = v*G + r*H` to an attribute value `v` under a
/// random blinding factor `r`.
///
/// * **Hiding, unconditionally.** For every value there is exactly one
///   blinding factor that gives this commitment, so `C` alone carries no
///   information about `v`, even against unlimited computing power.
/// * **Binding, computationally.** Opening `C` to two different values
///   means computing the discrete logarithm of `H` to the base `G`. That is
///   infeasible today and feasible for a large quantum computer.
/// * **Additively homomorphic.** `C1 + C2` commits to `v1 + v2` under
///   `r1 + r2` (the `+` and `-` operators, [`Opening::try_add`]).
///
/// The encoding is the 32-byte RFC 9496 encoding of the group element; the
/// text form (`Display`, `FromStr`, serde) is 64 lowercase hex digits.
/// Parsing accepts only canonical encodings and refuses the identity
/// element: that is the commitment to zero under a zero blinding factor,
/// which hides nothing.
///
/// # Example
///
/// ```
/// use legalis_crypto::zk::{AttributeValue, Commitment, commit};
///
/// let (commitment, opening) = commit(&AttributeValue::from(34u64))?;
/// commitment.verify_opening(&opening)?;
///
/// let text = commitment.to_string();
/// assert_eq!(text.parse::<Commitment>()?, commitment);
///
/// // Two commitments to the same value are unrelated group elements.
/// let (other, _) = commit(&AttributeValue::from(34u64))?;
/// assert_ne!(commitment, other);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Commitment {
    element: Element,
}

impl Commitment {
    /// Length of an encoded commitment in bytes.
    pub const LEN: usize = ELEMENT_LEN;

    /// Wraps a group element computed by this crate.
    pub(crate) fn from_element(element: Element) -> Self {
        Self { element }
    }

    /// The group element.
    pub(crate) fn element(&self) -> &Element {
        &self.element
    }

    /// Parses the 32-byte encoding.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the bytes are not the canonical
    /// encoding of a ristretto255 element, or encode the identity.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let element = Element::from_bytes("zk commitment", bytes)?;
        if element.point.is_identity() {
            return Err(CryptoError::malformed(
                "zk commitment",
                "the identity element is not accepted as a commitment",
            ));
        }
        Ok(Self { element })
    }

    /// `true` for the identity element (constant time), which
    /// [`Commitment::from_bytes`] refuses: it can arise from `c - c`,
    /// [`Commitment::mul_u64`] by zero or [`Opening::try_sub`] of an opening
    /// from itself, and is refused wherever a commitment is stored.
    #[must_use]
    pub fn is_identity(&self) -> bool {
        self.element.point.is_identity()
    }

    /// Refuses the identity element where a commitment would be stored.
    pub(crate) fn require_not_identity(&self, what: &'static str) -> Result<()> {
        if self.is_identity() {
            return Err(CryptoError::malformed(
                what,
                "the identity element is not accepted as a commitment",
            ));
        }
        Ok(())
    }

    /// The 32-byte encoding.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        *self.element.as_bytes()
    }

    /// Borrows the 32-byte encoding.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; Self::LEN] {
        self.element.as_bytes()
    }

    /// The commitment to `factor` times the committed value (under
    /// `factor` times the blinding factor).
    ///
    /// A factor of zero gives the identity element, which does not
    /// round-trip through [`Commitment::from_bytes`] and is refused by
    /// [`crate::zk::CommittedAttributes::insert`] (see
    /// [`Commitment::is_identity`]).
    #[must_use]
    pub fn mul_u64(&self, factor: u64) -> Self {
        Self::from_element(Element::new(self.element.point * Scalar::from(factor)))
    }

    /// Checks that `opening` opens this commitment.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] when it does not.
    pub fn verify_opening(&self, opening: &Opening) -> Result<()> {
        let expected = pedersen_commit(&opening.value_scalar, &opening.blinding)?;
        if expected == self.element.point {
            Ok(())
        } else {
            Err(CryptoError::verification("commitment opening"))
        }
    }
}

/// The commitment to the sum of the two committed values, under the sum of
/// the two blinding factors. The result may be the identity element (see
/// [`Commitment::is_identity`]), which does not round-trip.
impl std::ops::Add for Commitment {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self::from_element(Element::new(self.element.point + other.element.point))
    }
}

/// The commitment to the difference of the two committed values. `c - c`
/// is the identity element (see [`Commitment::is_identity`]), which does not
/// round-trip.
impl std::ops::Sub for Commitment {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self::from_element(Element::new(self.element.point - other.element.point))
    }
}

impl fmt::Debug for Commitment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Commitment({})", hex_encode(self.as_bytes()))
    }
}

impl fmt::Display for Commitment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex_encode(self.as_bytes()))
    }
}

impl FromStr for Commitment {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        if !is_lower_hex(s) {
            return Err(CryptoError::malformed(
                "zk commitment",
                "must be 64 lowercase hex digits",
            ));
        }
        Self::from_bytes(&hex_decode_array::<32>(s)?)
    }
}

impl Serialize for Commitment {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex_encode(self.as_bytes()))
    }
}

impl<'de> Deserialize<'de> for Commitment {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl Visitor<'_> for V {
            type Value = Commitment;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("64 lowercase hex digits")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Commitment, E> {
                v.parse().map_err(E::custom)
            }
        }
        deserializer.deserialize_str(V)
    }
}

/// What opens a [`Commitment`]: the value and the blinding factor. Whoever
/// holds an opening can prove statements about the committed value; whoever
/// sees it learns the value. It is zeroised on drop and redacted in
/// `Debug`.
///
/// # Secret byte layout (version 1)
///
/// | Field | Length | Content |
/// |---|---|---|
/// | magic | 4 | `"LGZO"` |
/// | version | 1 | `0x01` |
/// | value | variable | the attribute value: kind tag, then the value (see below) |
/// | blinding | 32 | the blinding factor, a canonical scalar, little-endian |
///
/// The value encoding is `0x01` + `u64` (unsigned), `0x02` + `i64`
/// (signed), `0x03` + scale byte + `i64` (amount), `0x04` + `0x00`/`0x01`
/// (boolean), `0x05` + `i64` (date), `0x06` + `u16` length + UTF-8 (text);
/// integers are big-endian.
///
/// # Example
///
/// ```
/// use legalis_crypto::zk::{AttributeValue, Opening, commit};
///
/// let (c1, o1) = commit(&AttributeValue::from(1_200u64))?;
/// let (c2, o2) = commit(&AttributeValue::from(800u64))?;
/// // The sum of two commitments opens to the sum of the values.
/// let total = o1.try_add(&o2)?;
/// assert_eq!(total.value(), &AttributeValue::from(2_000u64));
/// (c1 + c2).verify_opening(&total)?;
///
/// let restored = Opening::from_secret_bytes(o1.to_secret_bytes()?.expose())?;
/// c1.verify_opening(&restored)?;
/// assert_eq!(format!("{o1:?}"), "Opening(unsigned, redacted)");
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub struct Opening {
    value: AttributeValue,
    pub(crate) value_scalar: Scalar,
    pub(crate) blinding: Scalar,
}

impl Opening {
    /// An opening of `value` under `blinding`.
    pub(crate) fn from_parts(value: AttributeValue, blinding: Scalar) -> Result<Self> {
        let value_scalar = value.to_scalar()?;
        Ok(Self {
            value,
            value_scalar,
            blinding,
        })
    }

    /// The committed value.
    #[must_use]
    pub fn value(&self) -> &AttributeValue {
        &self.value
    }

    /// The kind of the committed value.
    #[must_use]
    pub fn kind(&self) -> AttributeKind {
        self.value.kind()
    }

    /// The commitment this opening opens.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Internal`] only if the generators cannot be derived.
    pub fn commitment(&self) -> Result<Commitment> {
        Ok(Commitment::from_element(Element::new(pedersen_commit(
            &self.value_scalar,
            &self.blinding,
        )?)))
    }

    /// Combines two openings of integer values of the same kind.
    fn combine(&self, other: &Self, subtract: bool) -> Result<Self> {
        if self.kind() != other.kind() {
            return Err(CryptoError::malformed(
                "zk opening",
                "the two values are of different kinds",
            ));
        }
        let (Some(a), Some(b)) = (self.value.integer(), other.value.integer()) else {
            return Err(CryptoError::unsupported(
                "arithmetic on a boolean or text attribute",
            ));
        };
        let result = if subtract { a - b } else { a + b };
        let out_of_range = || CryptoError::limit("the result does not fit the attribute kind");
        let value = match &self.value {
            AttributeValue::Unsigned(_) => {
                AttributeValue::Unsigned(u64::try_from(result).map_err(|_| out_of_range())?)
            }
            AttributeValue::Signed(_) => {
                AttributeValue::Signed(i64::try_from(result).map_err(|_| out_of_range())?)
            }
            AttributeValue::Date(_) => {
                AttributeValue::Date(i64::try_from(result).map_err(|_| out_of_range())?)
            }
            AttributeValue::Amount { scale, .. } => AttributeValue::Amount {
                minor_units: i64::try_from(result).map_err(|_| out_of_range())?,
                scale: *scale,
            },
            AttributeValue::Boolean(_) | AttributeValue::Text(_) => {
                return Err(CryptoError::unsupported(
                    "arithmetic on a boolean or text attribute",
                ));
            }
        };
        let blinding = if subtract {
            self.blinding - other.blinding
        } else {
            self.blinding + other.blinding
        };
        Self::from_parts(value, blinding)
    }

    /// The opening of the sum of two commitments (`c1 + c2`).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the kinds differ,
    /// [`CryptoError::Unsupported`] for boolean or text values,
    /// [`CryptoError::LimitExceeded`] when the sum leaves the range of the
    /// kind.
    pub fn try_add(&self, other: &Self) -> Result<Self> {
        self.combine(other, false)
    }

    /// The opening of the difference of two commitments (`c1 - c2`).
    ///
    /// # Errors
    ///
    /// As for [`Opening::try_add`].
    pub fn try_sub(&self, other: &Self) -> Result<Self> {
        self.combine(other, true)
    }

    /// A fresh opening of the same value under a new blinding factor, for a
    /// re-randomised commitment (see [`super::sigma::prove_same_value`]).
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`] when the generator fails.
    pub fn rerandomize_with(&self, rng: &mut dyn SecureRandom) -> Result<Self> {
        Self::from_parts(self.value.clone(), random_scalar(rng)?)
    }

    /// The secret encoding (see the type documentation).
    ///
    /// # Errors
    ///
    /// Never for an opening built by this crate; the `Result` mirrors the
    /// value encoder.
    pub fn to_secret_bytes(&self) -> Result<SecretBytes> {
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(&OPENING_MAGIC);
        out.push(ZK_FORMAT_VERSION);
        self.encode_body(&mut out)?;
        Ok(SecretBytes::from_vec(out))
    }

    /// Appends value and blinding factor (the body shared with the holder
    /// credential format).
    pub(crate) fn encode_body(&self, out: &mut Vec<u8>) -> Result<()> {
        self.value.encode(out)?;
        out.extend_from_slice(self.blinding.as_bytes());
        Ok(())
    }

    /// Reads a body written by [`Opening::encode_body`].
    pub(crate) fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        let value = AttributeValue::decode(r)?;
        let blinding = scalar_from_bytes("zk opening", r.take(ELEMENT_LEN)?)?;
        Self::from_parts(value, blinding)
    }

    /// Parses the secret encoding.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for bad magic, truncation, trailing bytes
    /// or a non-canonical scalar; [`CryptoError::UnsupportedVersion`] for
    /// an unknown version.
    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("zk opening", bytes);
        r.header(&OPENING_MAGIC, ZK_FORMAT_VERSION)?;
        let opening = Self::decode_body(&mut r)?;
        r.finish()?;
        Ok(opening)
    }
}

impl Clone for Opening {
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone(),
            value_scalar: self.value_scalar,
            blinding: self.blinding,
        }
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        self.value.zeroize();
        self.value_scalar.zeroize();
        self.blinding.zeroize();
    }
}

impl fmt::Debug for Opening {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Opening({}, redacted)", self.value.kind())
    }
}

/// Commits to `value` under a fresh random blinding factor from the system
/// CSPRNG. Returns the public commitment and the secret opening.
///
/// # Errors
///
/// [`CryptoError::RandomnessUnavailable`] when randomness cannot be drawn;
/// [`CryptoError::Malformed`] / [`CryptoError::LimitExceeded`] for a value
/// outside the limits (amount scale, text length).
pub fn commit(value: &AttributeValue) -> Result<(Commitment, Opening)> {
    commit_with(&mut SystemRandom, value)
}

/// As [`commit`], drawing the blinding factor from `rng` (a seeded
/// generator makes tests reproducible).
///
/// # Errors
///
/// As for [`commit`].
pub fn commit_with(
    rng: &mut dyn SecureRandom,
    value: &AttributeValue,
) -> Result<(Commitment, Opening)> {
    let opening = Opening::from_parts(value.clone(), random_scalar(rng)?)?;
    Ok((opening.commitment()?, opening))
}

#[cfg(test)]
mod tests {
    use curve25519_dalek::ristretto::RistrettoPoint;
    use curve25519_dalek::traits::Identity;

    use super::*;
    use crate::rand::DeterministicRng;
    use crate::zk::group::generators;

    fn rng(seed: u8) -> DeterministicRng {
        DeterministicRng::from_seed([seed; 32])
    }

    #[test]
    fn commitment_is_value_g_plus_blinding_h() {
        let (c, o) = commit_with(&mut rng(1), &AttributeValue::from(34u64)).unwrap();
        let gens = generators().unwrap();
        assert_eq!(
            c.element().point,
            gens.g * Scalar::from(34u64) + gens.h * o.blinding
        );
        c.verify_opening(&o).unwrap();
        assert_eq!(o.commitment().unwrap(), c);
        assert_eq!(o.value(), &AttributeValue::from(34u64));
        assert_eq!(o.kind(), AttributeKind::Unsigned);
    }

    #[test]
    fn hiding_needs_fresh_blinding_and_binding_rejects_other_openings() {
        let (c1, o1) = commit_with(&mut rng(1), &AttributeValue::from(34u64)).unwrap();
        let (c2, o2) = commit_with(&mut rng(2), &AttributeValue::from(34u64)).unwrap();
        assert_ne!(c1, c2);
        assert!(
            c1.verify_opening(&o2)
                .unwrap_err()
                .is_verification_failure()
        );
        // Same blinding, other value.
        let wrong = Opening::from_parts(AttributeValue::from(35u64), o1.blinding).unwrap();
        assert!(c1.verify_opening(&wrong).is_err());
        // Same seed, same commitment: the generator is the only randomness.
        let (c1_again, _) = commit_with(&mut rng(1), &AttributeValue::from(34u64)).unwrap();
        assert_eq!(c1, c1_again);
        let (c3, _) = commit(&AttributeValue::from(34u64)).unwrap();
        let (c4, _) = commit(&AttributeValue::from(34u64)).unwrap();
        assert_ne!(c3, c4);
    }

    #[test]
    fn homomorphic_addition_subtraction_and_scaling() {
        let (c1, o1) = commit_with(&mut rng(1), &AttributeValue::from(1_200u64)).unwrap();
        let (c2, o2) = commit_with(&mut rng(2), &AttributeValue::from(800u64)).unwrap();
        let sum = o1.try_add(&o2).unwrap();
        assert_eq!(sum.value(), &AttributeValue::from(2_000u64));
        (c1 + c2).verify_opening(&sum).unwrap();
        let difference = o1.try_sub(&o2).unwrap();
        assert_eq!(difference.value(), &AttributeValue::from(400u64));
        (c1 - c2).verify_opening(&difference).unwrap();
        // Unsigned 800 - 1200 has no unsigned result.
        assert!(o2.try_sub(&o1).unwrap_err().is_limit_exceeded());
        let tripled = Opening::from_parts(
            AttributeValue::from(3_600u64),
            o1.blinding * Scalar::from(3u64),
        )
        .unwrap();
        c1.mul_u64(3).verify_opening(&tripled).unwrap();

        let (cs, os) = commit_with(&mut rng(3), &AttributeValue::from(-5i64)).unwrap();
        let (ct, ot) = commit_with(&mut rng(4), &AttributeValue::from(3i64)).unwrap();
        let signed_sum = os.try_add(&ot).unwrap();
        assert_eq!(signed_sum.value(), &AttributeValue::from(-2i64));
        (cs + ct).verify_opening(&signed_sum).unwrap();
        let max = Opening::from_parts(AttributeValue::from(i64::MAX), Scalar::ONE).unwrap();
        assert!(max.try_add(&ot).unwrap_err().is_limit_exceeded());

        // Kinds must agree; text and booleans have no arithmetic.
        assert!(o1.try_add(&os).unwrap_err().is_malformed());
        let (_, text) = commit_with(&mut rng(5), &AttributeValue::from("JP")).unwrap();
        assert!(text.try_add(&text).unwrap_err().is_unsupported());
        let cents = Opening::from_parts(
            AttributeValue::Amount {
                minor_units: 150,
                scale: 2,
            },
            Scalar::ONE,
        )
        .unwrap();
        let yen = Opening::from_parts(
            AttributeValue::Amount {
                minor_units: 150,
                scale: 0,
            },
            Scalar::ONE,
        )
        .unwrap();
        assert!(cents.try_add(&yen).unwrap_err().is_malformed());
        assert_eq!(
            cents.try_add(&cents).unwrap().value(),
            &AttributeValue::Amount {
                minor_units: 300,
                scale: 2
            }
        );
    }

    #[test]
    fn text_forms_are_strict_and_the_identity_is_refused() {
        let (c, _) = commit_with(&mut rng(1), &AttributeValue::from(true)).unwrap();
        let text = c.to_string();
        assert_eq!(text.len(), 64);
        assert_eq!(text.parse::<Commitment>().unwrap(), c);
        assert!(text.to_uppercase().parse::<Commitment>().is_err());
        assert!(text[..62].parse::<Commitment>().is_err());
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Commitment>(&json).unwrap(), c);
        assert_eq!(Commitment::from_bytes(&c.to_bytes()).unwrap(), c);
        assert_eq!(format!("{c:?}"), format!("Commitment({text})"));

        assert!(
            Commitment::from_bytes(&[0u8; 32])
                .unwrap_err()
                .is_malformed()
        );
        assert!(Commitment::from_bytes(&[0xff; 32]).is_err());
        assert!(Commitment::from_bytes(&[1u8; 31]).is_err());
        // A commitment minus itself is the identity: it encodes, and the
        // encoding is refused on the way back in.
        let zero = c - c;
        assert_eq!(zero.element().point, RistrettoPoint::identity());
        assert!(Commitment::from_bytes(&zero.to_bytes()).is_err());
    }

    #[test]
    fn openings_round_trip_and_stay_out_of_debug() {
        for value in [
            AttributeValue::from(u64::MAX),
            AttributeValue::from(i64::MIN),
            AttributeValue::Amount {
                minor_units: -1,
                scale: 3,
            },
            AttributeValue::from(false),
            AttributeValue::Date(-5),
            AttributeValue::from("TOP-SECRET"),
        ] {
            let (c, o) = commit_with(&mut rng(7), &value).unwrap();
            let bytes = o.to_secret_bytes().unwrap();
            assert_eq!(&bytes.expose()[..5], b"LGZO\x01");
            let back = Opening::from_secret_bytes(bytes.expose()).unwrap();
            assert_eq!(back.value(), &value);
            c.verify_opening(&back).unwrap();
            let shown = format!("{o:?}");
            assert!(shown.ends_with("redacted)"));
            assert!(!shown.contains("TOP-SECRET"));
            // Every truncation and one trailing byte are refused.
            for cut in 0..bytes.len() {
                assert!(Opening::from_secret_bytes(&bytes.expose()[..cut]).is_err());
            }
            let mut longer = bytes.expose().to_vec();
            longer.push(0);
            assert!(Opening::from_secret_bytes(&longer).is_err());
        }
        let (_, o) = commit_with(&mut rng(7), &AttributeValue::from(1u64)).unwrap();
        let mut bytes = o.to_secret_bytes().unwrap().expose().to_vec();
        bytes[4] = 2;
        assert!(
            Opening::from_secret_bytes(&bytes)
                .unwrap_err()
                .is_unsupported()
        );
        bytes[4] = 1;
        let n = bytes.len();
        bytes[n - 32..].copy_from_slice(&[0xff; 32]);
        assert!(
            Opening::from_secret_bytes(&bytes)
                .unwrap_err()
                .is_malformed()
        );
    }

    #[test]
    fn rerandomised_openings_keep_the_value() {
        let (c, o) = commit_with(&mut rng(1), &AttributeValue::from(9u64)).unwrap();
        let fresh = o.rerandomize_with(&mut rng(2)).unwrap();
        assert_eq!(fresh.value(), o.value());
        assert_ne!(fresh.commitment().unwrap(), c);
    }
}

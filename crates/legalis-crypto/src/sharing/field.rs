//! The prime field of integer sharing and MPC: integers modulo the
//! Ed25519 group order ℓ = 2²⁵² + 27742317777372353535851937790883648493.

use std::fmt;
use std::ops::{Add, Mul, Neg, Sub};

use curve25519_dalek::scalar::Scalar;
use subtle::ConstantTimeEq;

use crate::error::{CryptoError, Result};
use crate::rand::SecureRandom;

/// The field order ℓ as 32 little-endian bytes, in hex.
pub const FIELD_ORDER_LE_HEX: &str =
    "edd3f55c1a631258d69cf7a2def9de1400000000000000000000000000000010";

/// An element of the prime field `Z/ℓ` (ℓ ≈ 2²⁵², the order of the
/// Ed25519 group), with constant-time arithmetic.
///
/// Signed integers are embedded as `v mod ℓ` and decoded as negative
/// above `ℓ / 2` ([`FieldElement::to_i128`]). Values may be secret (shares,
/// inputs), so `Debug` is redacted; field elements are `Copy` and are not
/// zeroised on drop (the types that hold secret elements — shares and the
/// MPC parties — zeroise them).
///
/// # Example
///
/// ```
/// use legalis_crypto::sharing::FieldElement;
///
/// let x = FieldElement::from_i128(-20) * FieldElement::from_u64(3) + FieldElement::one();
/// assert_eq!(x.to_i128()?, -59);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FieldElement(pub(crate) Scalar);

/// 2¹²⁷ as a scalar: `|v| < 2¹²⁷` decodes as an `i128`.
fn two_pow(bits: u32) -> Scalar {
    let mut bytes = [0u8; 32];
    bytes[(bits / 8) as usize] = 1 << (bits % 8);
    Scalar::from_bytes_mod_order(bytes)
}

impl FieldElement {
    /// Zero.
    #[must_use]
    pub fn zero() -> Self {
        Self(Scalar::ZERO)
    }

    /// One.
    #[must_use]
    pub fn one() -> Self {
        Self(Scalar::ONE)
    }

    /// Embeds an unsigned integer.
    #[must_use]
    pub fn from_u64(v: u64) -> Self {
        Self(Scalar::from(v))
    }

    /// Embeds an unsigned integer.
    #[must_use]
    pub fn from_u128(v: u128) -> Self {
        Self(Scalar::from(v))
    }

    /// Embeds a signed integer as `v mod ℓ`.
    #[must_use]
    pub fn from_i128(v: i128) -> Self {
        let mag = Scalar::from(v.unsigned_abs());
        if v < 0 { Self(-mag) } else { Self(mag) }
    }

    /// A uniformly random element (64 random bytes reduced mod ℓ).
    ///
    /// # Errors
    ///
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn random(rng: &mut dyn SecureRandom) -> Result<Self> {
        let mut wide = zeroize::Zeroizing::new([0u8; 64]);
        rng.fill_bytes(wide.as_mut_slice())?;
        Ok(Self(Scalar::from_bytes_mod_order_wide(&wide)))
    }

    /// The canonical 32-byte little-endian encoding.
    #[must_use]
    pub fn to_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    /// Parses a canonical 32-byte little-endian encoding (`< ℓ`).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a value `≥ ℓ`.
    pub fn from_bytes(bytes: &[u8; 32]) -> Result<Self> {
        Option::from(Scalar::from_canonical_bytes(*bytes))
            .map(Self)
            .ok_or_else(|| CryptoError::malformed("field element", "not below the field order"))
    }

    /// The value as an unsigned integer.
    ///
    /// # Errors
    ///
    /// [`CryptoError::LimitExceeded`] when it is `2¹²⁸` or more (including
    /// every embedded negative number).
    pub fn to_u128(&self) -> Result<u128> {
        let b = self.0.to_bytes();
        if b[16..].iter().any(|&x| x != 0) {
            return Err(CryptoError::limit("field element does not fit a u128"));
        }
        let mut lo = [0u8; 16];
        lo.copy_from_slice(&b[..16]);
        Ok(u128::from_le_bytes(lo))
    }

    /// The value as a signed integer (`v` or `v − ℓ`, whichever is smaller
    /// in absolute value).
    ///
    /// # Errors
    ///
    /// [`CryptoError::LimitExceeded`] when that does not fit an `i128`.
    pub fn to_i128(&self) -> Result<i128> {
        let limit = two_pow(127);
        // Non-negative candidates: v < 2^127.
        if let Ok(v) = self.to_u128()
            && let Ok(v) = i128::try_from(v)
        {
            return Ok(v);
        }
        // Negative candidates: ℓ − v ≤ 2^127.
        let neg = -self.0;
        let b = neg.to_bytes();
        if b[16..].iter().all(|&x| x == 0) {
            let mut lo = [0u8; 16];
            lo.copy_from_slice(&b[..16]);
            let mag = u128::from_le_bytes(lo);
            if neg == limit {
                return Ok(i128::MIN);
            }
            if let Ok(m) = i128::try_from(mag) {
                return Ok(-m);
            }
        }
        Err(CryptoError::limit("field element does not fit an i128"))
    }

    /// The multiplicative inverse, or `None` for zero.
    #[must_use]
    pub fn invert(&self) -> Option<Self> {
        if bool::from(self.0.ct_eq(&Scalar::ZERO)) {
            None
        } else {
            Some(Self(self.0.invert()))
        }
    }

    /// `2^bits` (crate-internal, `bits < 252`).
    pub(crate) fn pow2(bits: u32) -> Self {
        Self(two_pow(bits))
    }
}

impl Add for FieldElement {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self(self.0 + rhs.0)
    }
}

impl Sub for FieldElement {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0 - rhs.0)
    }
}

impl Mul for FieldElement {
    type Output = Self;
    fn mul(self, rhs: Self) -> Self {
        Self(self.0 * rhs.0)
    }
}

impl Neg for FieldElement {
    type Output = Self;
    fn neg(self) -> Self {
        Self(-self.0)
    }
}

impl fmt::Debug for FieldElement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FieldElement(redacted)")
    }
}

impl zeroize::Zeroize for FieldElement {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}
